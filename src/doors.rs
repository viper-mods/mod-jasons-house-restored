//! GTA VI (`1.0.2.1`) native `CDoorSystem` slot-12 door unlocking for Jason's Keys house.
//!
//! Discovers every door object within `28 m` of [`crate::config::DOOR_SCAN_CENTER`] via:
//! 1. Direct `CObjectDoorComponent` (`ObjectEcs_GetComp5`, RVA `0x04FB_BE70`) -> `CDoorSystemData*`
//!    (`+0x40`) with verified 4-byte function prologues, AND
//! 2. Verified script-native fallback (`Native_IsObjectADoor` `0xB462B7D1CCF5FD3E` ->
//!    `Native_GetDoorHashFromObject` `0x00D31BCE46639701` -> `CDoorSystem_FindDoorByHash` /
//!    `Native_DoorSystemSetFlag` `0xE7B4FE10ADC1E3B8`) if a future update shifts any RVA.
//!
//! Writes `LOCK_CLEAR_MASK = 0x0038_0001` (value `0`, `clear = 0`) strictly into priority slot `12`
//! (`clear_lower = 0`) so vanilla/story lock slots `0..11` (including Chapter 1/post-Chapter 1
//! story locks in slots 7 & 8) remain untouched underneath and revert cleanly via
//! `CDoorSystemData_ClearLockSlot(data, 12)` on toggle off, mission start, or unload.

use alloc::vec::Vec;
use core::ptr;

use viper::{Game, Vec3};
use viper_rt::command::{Args, Handle};
use viper_rt::engine::{self, Pool};
use viper_rt::link::game_addr;

/// `CObjectDoorComponent* ObjectEcs_GetComp5(u32 entity_id)`.
const RVA_OBJECT_ECS_GET_COMP5: u32 = 0x04FB_BE70;
const PROLOGUE_OBJECT_ECS_GET_COMP5: [u8; 4] = [0x89, 0xC8, 0x25, 0x00];

/// `CDoorSystemData* CDoorSystem_FindDoorByHash(u64 door_hash)` (RW-locked SwissTable lookup).
const RVA_DOOR_SYSTEM_FIND_BY_HASH: u32 = 0x0068_6700;
const PROLOGUE_DOOR_SYSTEM_FIND_BY_HASH: [u8; 4] = [0x41, 0x57, 0x41, 0x56];

/// `void CDoorSystemData_SetLockSlot(CDoorSystemData*, u16 slot, const DoorFlagRequest*, u8 clear_lower)`.
const RVA_DOOR_SET_LOCK_SLOT: u32 = 0x0136_0120;
const PROLOGUE_DOOR_SET_LOCK_SLOT: [u8; 4] = [0x41, 0x57, 0x41, 0x56];

/// `void CDoorSystemData_ClearLockSlot(CDoorSystemData*, u16 slot)`.
const RVA_DOOR_CLEAR_LOCK_SLOT: u32 = 0x0121_9100;
const PROLOGUE_DOOR_CLEAR_LOCK_SLOT: [u8; 4] = [0x56, 0x57, 0x53, 0x48];

/// Verified script-native fallback hashes (`game_scarlett_master.exe` 1.0.2.1).
const NATIVE_IS_OBJECT_A_DOOR: u64 = 0xB462_B7D1_CCF5_FD3E;
const NATIVE_GET_DOOR_HASH_FROM_OBJECT: u64 = 0x00D3_1BCE_4663_9701;
const NATIVE_DOOR_SYSTEM_SET_FLAG: u64 = 0xE7B4_FE10_ADC1_E3B8;

/// `CObjectDoorComponent` offset to `CDoorSystemData*`.
const COMP5_DOOR_DATA: usize = 0x40;

/// `CDoorSystemData` field offsets (verified in GTA VI 1.0.2.1).
const DATA_DOOR_HASH: usize = 0x10;
const DATA_FLAGS: usize = 0x34;
const DATA_LOCK_SLOT_12_MASK: usize = 0xA0;
const DATA_SCRIPT_OWNER_SLOT8: usize = 0xD4;
const DATA_SCRIPT_OWNER_SLOT7: usize = 0xD8;
const DATA_SCRIPT_OWNER_SLOT4: usize = 0xDC;
const DATA_CURRENT_OPEN_RATIO_F16: usize = 0xEA;

/// Highest-priority lock layer (`0..13`), unused by game scripts and story missions.
pub const MOD_LOCK_SLOT: u16 = 12;

/// `CDoorSystemData::flags` bit 0: standard lock.
pub const FLAG_LOCKED: u32 = 0x0000_0001;
/// `CDoorSystemData::flags` bit 19: sealed / permanent lock.
pub const FLAG_SEALED: u32 = 0x0008_0000;
/// `CDoorSystemData::flags` bit 20: barricaded / key-locked.
pub const FLAG_BARRICADED: u32 = 0x0010_0000;
/// `CDoorSystemData::flags` bit 21: frozen shut (locks physics body).
pub const FLAG_FROZEN_SHUT: u32 = 0x0020_0000;

/// Complete lock-clearing bitmask matching `CDoorSystemData_CanOpenFromFlags` (`0x02C17F30`).
pub const LOCK_CLEAR_MASK: u32 = FLAG_LOCKED | FLAG_SEALED | FLAG_BARRICADED | FLAG_FROZEN_SHUT;

/// Maximum unique door hashes tracked for Jason's house restoration.
const MAX_TRACKED_DOORS: usize = 256;

/// 12-byte lock-flag mutation request passed to `CDoorSystemData_SetLockSlot`.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DoorFlagRequest {
    /// Bits to write into `lock_slots[slot].mask`.
    pub mask: u32,
    /// Bit values to write into `lock_slots[slot].value`.
    pub value: u32,
    /// Bits to clear from `lock_slots[slot].mask`.
    pub clear: u32,
}

impl DoorFlagRequest {
    /// Request forcing all lock/seal/barricade/freeze bits to `0` on priority slot `12`.
    pub const fn unlock_all() -> Self {
        Self {
            mask: LOCK_CLEAR_MASK,
            value: 0,
            clear: 0,
        }
    }
}

/// Exact inverse of `CDoorSystemData_CanOpenFromFlags` (`0x02C17F30`):
/// a door is freely openable iff `(flags & 0x28_0000) != 0x08_0000 && (flags & 0x30_0001) == 0`.
#[inline]
pub const fn is_locked_flags(flags: u32) -> bool {
    (flags & (FLAG_SEALED | FLAG_FROZEN_SHUT)) == FLAG_SEALED
        || (flags & (FLAG_LOCKED | FLAG_BARRICADED | FLAG_FROZEN_SHUT)) != 0
}

/// Pure `no_std` IEEE-754 binary16 (half-precision) to `f32` converter for reading
/// `CDoorSystemData::current_open_ratio_f16` (`+0xEA`).
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let frac = (bits & 0x03FF) as u32;

    let f32_bits = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut f = frac;
            let mut e: i32 = -14;
            while (f & 0x0400) == 0 {
                f <<= 1;
                e -= 1;
            }
            f &= 0x03FF;
            sign | (((e + 127) as u32) << 23) | (f << 13)
        }
    } else if exp == 31 {
        sign | (0xFF << 23) | (frac << 13)
    } else {
        sign | ((exp + 112) << 23) | (frac << 13)
    };
    f32::from_bits(f32_bits)
}

/// Result of one house door scan/unlock pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DoorScanSummary {
    pub doors_in_range: u32,
    pub locked_before: u32,
    pub unlocked_this_pass: u32,
    pub unlocked_now: u32,
    pub total_tracked: usize,
    pub used_native_fallback: bool,
}

/// Diagnostic snapshot of one door near Jason's house.
#[derive(Clone, Copy, Debug)]
pub struct DoorDiag {
    pub door_hash: u64,
    pub model_hash: u64,
    pub pos: Vec3,
    pub dist_m: f32,
    pub flags: u32,
    pub slot12_mask: u32,
    pub owner_slot8: u32,
    pub owner_slot7: u32,
    pub owner_slot4: u32,
    pub open_ratio: f32,
}

/// Stateful manager tracking every house door hash we overrode in slot 12 so we can revert cleanly.
#[derive(Default)]
pub struct DoorRestorer {
    tracked: Vec<u64>,
    rva_checked: bool,
    rva_ok: bool,
}

impl DoorRestorer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tracked_count(&self) -> usize {
        self.tracked.len()
    }

    pub fn rva_verified(&mut self) -> bool {
        if !self.rva_checked {
            self.rva_checked = true;
            self.rva_ok = verify_door_prologues();
            if self.rva_ok {
                viper::log!("jasons-house: CDoorSystem 1.0.2.1 prologues verified");
            } else {
                viper::log!("jasons-house: CDoorSystem RVA prologue mismatch — using script-native fallback");
            }
        }
        self.rva_ok
    }

    fn record_hash(&mut self, hash: u64) {
        if hash != 0 && self.tracked.len() < MAX_TRACKED_DOORS && !self.tracked.contains(&hash) {
            self.tracked.push(hash);
        }
    }

    /// Scans `Pool::Objects` within `radius_m` of `center`, discovers all doors, and applies our
    /// slot-12 unlock override (`clear_lower = 0`) so Jason's doors open physically.
    pub fn unlock_around(&mut self, g: &Game<'_>, center: Vec3, radius_m: f32) -> DoorScanSummary {
        let mut summary = DoorScanSummary::default();
        let r2 = radius_m * radius_m;
        let use_rva = self.rva_verified();

        if use_rva {
            let mut visited: Vec<u64> = Vec::new();
            let mut unlocked_now_hashes: Vec<u64> = Vec::new();
            let req = DoorFlagRequest::unlock_all();

            // SAFETY: inside VIper main-thread tick hook; all pointers validated with `plausible`.
            unsafe {
                for obj in Pool::Objects.live() {
                    let pos = engine::position(obj);
                    if !pos.is_finite() || dist_sq(pos, center) > r2 {
                        continue;
                    }
                    let Some(data) = resolve_object_door_data(g, obj) else {
                        continue;
                    };
                    let hash = engine::rd::<u64>(data + DATA_DOOR_HASH);
                    if hash == 0 || visited.contains(&hash) {
                        continue;
                    }
                    visited.push(hash);
                    summary.doors_in_range += 1;

                    let flags = engine::rd::<u32>(data + DATA_FLAGS);
                    let slot12 = engine::rd::<u32>(data + DATA_LOCK_SLOT_12_MASK);
                    let was_locked = is_locked_flags(flags);
                    if was_locked {
                        summary.locked_before += 1;
                    }

                    if was_locked || (slot12 & LOCK_CLEAR_MASK) != LOCK_CLEAR_MASK {
                        door_set_lock_slot(data, MOD_LOCK_SLOT, &req, 0);
                        self.record_hash(hash);
                        if was_locked {
                            summary.unlocked_this_pass += 1;
                        }
                    } else if slot12 != 0 {
                        self.record_hash(hash);
                    }

                    let after = engine::rd::<u32>(data + DATA_FLAGS);
                    if !is_locked_flags(after) && !unlocked_now_hashes.contains(&hash) {
                        unlocked_now_hashes.push(hash);
                        summary.unlocked_now += 1;
                    }
                }
            }
        } else {
            summary.used_native_fallback = true;
            let mut visited: Vec<u64> = Vec::new();
            // SAFETY: main-thread tick hook; script natives validated via `call_by_hash`.
            unsafe {
                for obj in Pool::Objects.live() {
                    let pos = engine::position(obj);
                    if !pos.is_finite() || dist_sq(pos, center) > r2 {
                        continue;
                    }
                    let Some(hash) = native_door_hash_for_object(g, obj) else {
                        continue;
                    };
                    if hash == 0 || visited.contains(&hash) {
                        continue;
                    }
                    visited.push(hash);
                    summary.doors_in_range += 1;
                    if native_door_unlock_fallback(g, hash) {
                        self.record_hash(hash);
                        summary.unlocked_this_pass += 1;
                        summary.unlocked_now += 1;
                    }
                }
            }
        }

        summary.total_tracked = self.tracked.len();
        summary
    }

    /// Clears slot 12 on every tracked house door, restoring vanilla/story lock layers `0..11`.
    pub fn restore_all(&mut self) -> u32 {
        if self.tracked.is_empty() {
            return 0;
        }
        let hashes = core::mem::take(&mut self.tracked);
        if !self.rva_verified() {
            return 0;
        }
        let mut restored = 0u32;
        for hash in hashes {
            // SAFETY: verified `CDoorSystem_FindDoorByHash` + `CDoorSystemData_ClearLockSlot`.
            unsafe {
                let data = door_find_by_hash(hash);
                if engine::plausible(data) {
                    door_clear_lock_slot(data, MOD_LOCK_SLOT);
                    restored += 1;
                }
            }
        }
        restored
    }

    /// Collects read-only diagnostics for every door within `radius_m` of `center`.
    pub fn diagnose_around(&mut self, g: &Game<'_>, center: Vec3, radius_m: f32) -> Vec<DoorDiag> {
        let mut out = Vec::new();
        let r2 = radius_m * radius_m;
        let use_rva = self.rva_verified();
        let mut seen: Vec<u64> = Vec::new();

        // SAFETY: main-thread tick hook; read-only inspection with `plausible` checks.
        unsafe {
            for obj in Pool::Objects.live() {
                let pos = engine::position(obj);
                if !pos.is_finite() || dist_sq(pos, center) > r2 {
                    continue;
                }
                let model_hash = engine::model_of(obj);
                if use_rva {
                    let Some(data) = resolve_object_door_data(g, obj) else {
                        continue;
                    };
                    let hash = engine::rd::<u64>(data + DATA_DOOR_HASH);
                    if hash == 0 || seen.contains(&hash) {
                        continue;
                    }
                    seen.push(hash);
                    out.push(DoorDiag {
                        door_hash: hash,
                        model_hash,
                        pos,
                        dist_m: pos.distance(center),
                        flags: engine::rd::<u32>(data + DATA_FLAGS),
                        slot12_mask: engine::rd::<u32>(data + DATA_LOCK_SLOT_12_MASK),
                        owner_slot8: engine::rd::<u32>(data + DATA_SCRIPT_OWNER_SLOT8),
                        owner_slot7: engine::rd::<u32>(data + DATA_SCRIPT_OWNER_SLOT7),
                        owner_slot4: engine::rd::<u32>(data + DATA_SCRIPT_OWNER_SLOT4),
                        open_ratio: f16_to_f32(engine::rd::<u16>(data + DATA_CURRENT_OPEN_RATIO_F16)),
                    });
                } else if let Some(hash) = native_door_hash_for_object(g, obj) {
                    if hash == 0 || seen.contains(&hash) {
                        continue;
                    }
                    seen.push(hash);
                    out.push(DoorDiag {
                        door_hash: hash,
                        model_hash,
                        pos,
                        dist_m: pos.distance(center),
                        flags: 0,
                        slot12_mask: 0,
                        owner_slot8: 0,
                        owner_slot7: 0,
                        owner_slot4: 0,
                        open_ratio: 0.0,
                    });
                }
            }
        }

        out
    }
}

#[inline]
fn dist_sq(a: Vec3, b: Vec3) -> f32 {
    let dx = a.x - b.x;
    let dy = a.y - b.y;
    let dz = a.z - b.z;
    dx * dx + dy * dy + dz * dz
}

fn check_prologue(rva: u32, expected: [u8; 4]) -> bool {
    let addr = game_addr(rva);
    if !engine::plausible(addr) {
        return false;
    }
    // SAFETY: `addr` is inside the verified mapped game image.
    let actual = unsafe { ptr::read_unaligned(addr as *const [u8; 4]) };
    actual == expected
}

fn verify_door_prologues() -> bool {
    check_prologue(RVA_OBJECT_ECS_GET_COMP5, PROLOGUE_OBJECT_ECS_GET_COMP5)
        && check_prologue(RVA_DOOR_SYSTEM_FIND_BY_HASH, PROLOGUE_DOOR_SYSTEM_FIND_BY_HASH)
        && check_prologue(RVA_DOOR_SET_LOCK_SLOT, PROLOGUE_DOOR_SET_LOCK_SLOT)
        && check_prologue(RVA_DOOR_CLEAR_LOCK_SLOT, PROLOGUE_DOOR_CLEAR_LOCK_SLOT)
}

unsafe fn object_get_comp5(entity_id: u32) -> usize {
    let f: extern "C" fn(u32) -> usize = core::mem::transmute(game_addr(RVA_OBJECT_ECS_GET_COMP5));
    f(entity_id)
}

unsafe fn door_find_by_hash(door_hash: u64) -> usize {
    let f: extern "C" fn(u64) -> usize = core::mem::transmute(game_addr(RVA_DOOR_SYSTEM_FIND_BY_HASH));
    f(door_hash)
}

unsafe fn door_set_lock_slot(data: usize, slot: u16, req: &DoorFlagRequest, clear_lower: u8) {
    let f: extern "C" fn(usize, u16, *const DoorFlagRequest, u8) =
        core::mem::transmute(game_addr(RVA_DOOR_SET_LOCK_SLOT));
    f(data, slot, req as *const DoorFlagRequest, clear_lower);
}

unsafe fn door_clear_lock_slot(data: usize, slot: u16) {
    let f: extern "C" fn(usize, u16) = core::mem::transmute(game_addr(RVA_DOOR_CLEAR_LOCK_SLOT));
    f(data, slot);
}

/// Resolves an object's `CDoorSystemData*` via `CObjectDoorComponent` (comp 5), falling back to
/// `Native_IsObjectADoor` -> `Native_GetDoorHashFromObject` -> `CDoorSystem_FindDoorByHash`.
unsafe fn resolve_object_door_data(g: &Game<'_>, obj: usize) -> Option<usize> {
    let entity_id = engine::entity_id(obj);
    if entity_id != 0 {
        let comp5 = object_get_comp5(entity_id);
        if engine::plausible(comp5) {
            let data = engine::rd::<usize>(comp5 + COMP5_DOOR_DATA);
            if engine::plausible(data) {
                return Some(data);
            }
        }
    }
    let hash = native_door_hash_for_object(g, obj)?;
    if hash == 0 {
        return None;
    }
    let data = door_find_by_hash(hash);
    engine::plausible(data).then_some(data)
}

unsafe fn native_door_hash_for_object(g: &Game<'_>, obj: usize) -> Option<u64> {
    let raw_h = engine::script_handle(obj);
    if raw_h[0] == 0 {
        return None;
    }
    let handle = Handle(raw_h);
    let mut a = Args::new();
    a.handle(handle);
    let is_door = g
        .call_by_hash(NATIVE_IS_OBJECT_A_DOOR, &a, 1)
        .is_some_and(|r| r.bool());
    if !is_door {
        return None;
    }
    let mut a2 = Args::new();
    a2.handle(handle);
    let hash = g.call_by_hash(NATIVE_GET_DOOR_HASH_FROM_OBJECT, &a2, 1)?.u64();
    (hash != 0).then_some(hash)
}

/// Script-native fallback when direct RVA prologues don't match: clears locked/sealed/barricaded/frozen bits.
unsafe fn native_door_unlock_fallback(g: &Game<'_>, door_hash: u64) -> bool {
    let mut any_ok = false;
    for flag in [FLAG_LOCKED, FLAG_SEALED, FLAG_BARRICADED, FLAG_FROZEN_SHUT] {
        let mut a = Args::new();
        a.u64(door_hash).u32(flag).bool(false);
        if g.call_by_hash(NATIVE_DOOR_SYSTEM_SET_FLAG, &a, 0).is_some() {
            any_ok = true;
        }
    }
    any_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unlock_request_clears_all_four_lock_bits_without_touching_lower_slots() {
        let req = DoorFlagRequest::unlock_all();
        assert_eq!(req.mask, 0x0038_0001);
        assert_eq!(req.value, 0);
        assert_eq!(req.clear, 0);
        assert_eq!(MOD_LOCK_SLOT, 12);
    }

    #[test]
    fn locked_flag_predicate_matches_engine() {
        assert!(!is_locked_flags(0));
        assert!(is_locked_flags(FLAG_LOCKED));
        assert!(is_locked_flags(FLAG_SEALED));
        assert!(is_locked_flags(FLAG_BARRICADED));
        assert!(is_locked_flags(FLAG_FROZEN_SHUT));
        assert!(is_locked_flags(LOCK_CLEAR_MASK));
        // Unrelated non-lock bits should stay openable.
        assert!(!is_locked_flags(0x0000_0004));
    }

    #[test]
    fn f16_decoding_common_ratios() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert!((f16_to_f32(0x3C00) - 1.0).abs() < 1e-6);
        assert!((f16_to_f32(0xBC00) + 1.0).abs() < 1e-6);
        assert!((f16_to_f32(0x3800) - 0.5).abs() < 1e-6);
    }
}
