//! GTA VI (`1.0.2.1`) `CInteriorProxy` uncapping, un-disabling, pinning, and entity-set inspection
//! for Jason's Leonida Keys stilt house (`interior 0x4905FBC6` at `(-2351.63, -5522.83, 8.42)`).
//!
//! When the player is within [`crate::config::INTERIOR_PIN_RADIUS_M`] (`100 m`), we:
//! 1. Query `Native_GetInteriorAtCoords` (`0xA3B9_6F8F_322C_9361`) and `Player::interior()` for
//!    read-only interior ID / readiness reporting (`0x22501` / `0x4905FBC6`).
//! 2. Scan the `CInteriorProxy` pool (`0x09E5_76C8`) within `45 m` of Jason's house (or matching
//!    name hash `0x4905FBC6`): clear `is_capped` via `CInteriorProxy_SetIsCapped(proxy, 0)` and
//!    clear `is_disabled` (`+0xB0` bit 15) if set, recording the original state so we restore it
//!    cleanly on toggle off, mission active, leaving `140 m`, or mod unload.
//! 3. Keep the proxy loaded via `CInteriorProxy_SetRequestedState(proxy, 4, 4, 0)` directly
//!    (unlike `PIN_INTERIOR_IN_MEMORY`, this does not dereference `scrThread::GetActiveThread()`).

use alloc::vec::Vec;
use core::ptr;

use viper::{Game, Vec3};
use viper_rt::command::Args;
use viper_rt::engine;
use viper_rt::link::game_addr;

use crate::config::{
    HOUSE_INTERIOR_ANCHOR, HOUSE_INTERIOR_FLOOR, INTERIOR_PROXY_SEARCH_RADIUS_M,
    JASONS_HOUSE_INTERIOR_HASH,
};

/// `CInteriorProxy` pool descriptor (`+0x00 base`, `+0x08 stride`, `+0x0C count`, `+0x28 flags`, `+0x30 mask`).
const RVA_INTERIOR_PROXY_POOL: u32 = 0x09E5_76C8;

/// `void CInteriorProxy_SetIsCapped(CInteriorProxy*, u8 capped)`.
const RVA_PROXY_SET_IS_CAPPED: u32 = 0x0266_4870;
const PROLOGUE_PROXY_SET_IS_CAPPED: [u8; 4] = [0x56, 0x53, 0x48, 0x83];

/// `void CInteriorProxy_SetRequestedState(CInteriorProxy*, u32 requester, u32 state, u8 immediate)`.
const RVA_PROXY_SET_REQUESTED_STATE: u32 = 0x0548_3220;
const PROLOGUE_PROXY_SET_REQUESTED_STATE: [u8; 4] = [0x41, 0x56, 0x56, 0x57];

/// Verified read-only script-native interior lookup (`game_scarlett_master.exe` 1.0.2.1).
const NATIVE_GET_INTERIOR_AT_COORDS: u64 = 0xA3B9_6F8F_322C_9361;

/// `CInteriorProxy` field offsets (verified in GTA VI 1.0.2.1).
const PROXY_POS: usize = 0x20;
const PROXY_FLAGS_U16: usize = 0xB0;
const PROXY_LOAD_STATE: usize = 0xC1;
const PROXY_CAP_FLAGS: usize = 0xC4;
const PROXY_ENTITY_SET_COUNT: usize = 0xFC;
const PROXY_ENTITY_SET_PTR: usize = 0x100;
const PROXY_NAME_HASH: usize = 0x110;

const FLAG_CAPPED: u16 = 0x2000;
const FLAG_DISABLED: u16 = 0x8000;
const CAP_FLAG_CAP_REQ: u8 = 0x10;

const REQUESTER_SCRIPT: u32 = 4;
const STATE_FULL_LOAD: u8 = 4;

const MAX_PROXY_SLOTS: usize = 65_536;
const MIN_PROXY_STRIDE: usize = 0x120;
const MAX_PROXY_STRIDE: usize = 0x1000;
const MAX_ENTITY_SETS_LOG: usize = 64;

#[derive(Clone, Copy, Debug)]
struct SavedProxy {
    slot: usize,
    was_capped: bool,
    was_disabled: bool,
}

/// Summary of one interior restoration pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InteriorStatus {
    pub pinned_interior_id: u32,
    pub interior_ready: bool,
    pub proxies_in_range: u32,
    pub proxies_uncapped: u32,
    pub proxies_enabled: u32,
    pub proxies_loaded: u32,
}

/// Diagnostic snapshot of one `CInteriorProxy` slot near Jason's house.
#[derive(Clone, Debug)]
pub struct ProxyDiag {
    pub slot: usize,
    pub name_hash: u64,
    pub pos: Vec3,
    pub dist_m: f32,
    pub flags: u16,
    pub is_capped: bool,
    pub is_disabled: bool,
    pub load_state: u8,
    pub cap_flags: u8,
    pub entity_sets: Vec<u32>,
}

/// Stateful manager keeping Jason's stilt house interior uncapped, enabled, and pinned while home.
#[derive(Default)]
pub struct InteriorRestorer {
    saved_proxies: Vec<SavedProxy>,
    pinned_interior_id: Option<u32>,
    rva_checked: bool,
    rva_ok: bool,
}

impl InteriorRestorer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pinned_id(&self) -> Option<u32> {
        self.pinned_interior_id
    }

    fn rva_verified(&mut self) -> bool {
        if !self.rva_checked {
            self.rva_checked = true;
            self.rva_ok = verify_interior_prologues();
            if self.rva_ok {
                viper::log!("jasons-house: CInteriorProxy 1.0.2.1 prologues verified");
            } else {
                viper::log!("jasons-house: CInteriorProxy RVA prologue mismatch — using native pin only");
            }
        }
        self.rva_ok
    }

    /// Uncaps/enables nearby `CInteriorProxy` entries for Jason's house and pins the interior ID.
    pub fn ensure_loaded(&mut self, g: &Game<'_>) -> InteriorStatus {
        let mut status = InteriorStatus::default();

        // 1. Resolve & pin the live interior ID via script native (checking anchor, floor, upper deck,
        //    live player interior when close, and interior name hash).
        let probe_points = [
            HOUSE_INTERIOR_ANCHOR,
            HOUSE_INTERIOR_FLOOR,
            Vec3::new(-2349.97, -5536.00, 11.22),
            Vec3::new(-2351.00, -5526.00, 10.50),
        ];
        let mut interior_id = 0u32;
        for pt in probe_points {
            let id = native_get_interior_at_coords(g, pt);
            if id != 0 {
                interior_id = id;
                break;
            }
        }
        if interior_id == 0 {
            if let Ok(me) = g.player() {
                if me
                    .position()
                    .is_ok_and(|p| p.distance(HOUSE_INTERIOR_ANCHOR) <= 30.0)
                {
                    if let Ok(Some(id)) = me.interior() {
                        interior_id = id;
                    }
                }
            }
        }
        if interior_id == 0 {
            if let Some(id) = g.interior_by_name(JASONS_HOUSE_INTERIOR_HASH as u64) {
                interior_id = id.id();
            }
        }
        if interior_id != 0 {
            if self.pinned_interior_id != Some(interior_id) {
                self.pinned_interior_id = Some(interior_id);
                viper::log!(
                    "jasons-house: resolved live interior id {interior_id:#x} (ready={})",
                    native_is_interior_ready(interior_id)
                );
            }
            status.pinned_interior_id = interior_id;
            status.interior_ready = native_is_interior_ready(interior_id);
        }

        // 2. Uncap, un-disable, and request full load state on Jason's house CInteriorProxy slots.
        if !self.rva_verified() {
            return status;
        }
        let Some(pool) = read_proxy_pool() else {
            return status;
        };
        let r2 = INTERIOR_PROXY_SEARCH_RADIUS_M * INTERIOR_PROXY_SEARCH_RADIUS_M;

        // SAFETY: validated pool header & slot occupancy mask inside VIper tick hook.
        unsafe {
            for slot in 0..pool.count {
                let Some(proxy) = pool.slot_ptr(slot) else {
                    continue;
                };
                let pos = read_proxy_pos(proxy);
                let name_hash = engine::rd::<u64>(proxy + PROXY_NAME_HASH);
                let hash_matches = (name_hash as u32) == JASONS_HOUSE_INTERIOR_HASH;
                let near_house = dist_sq(pos, HOUSE_INTERIOR_ANCHOR) <= r2
                    || dist_sq(pos, HOUSE_INTERIOR_FLOOR) <= r2;
                if !hash_matches && !near_house {
                    continue;
                }

                status.proxies_in_range += 1;
                let flags = engine::rd::<u16>(proxy + PROXY_FLAGS_U16);
                let cap_flags = engine::rd::<u8>(proxy + PROXY_CAP_FLAGS);
                let was_capped = (flags & FLAG_CAPPED) != 0 || (cap_flags & CAP_FLAG_CAP_REQ) != 0;
                let was_disabled = (flags & FLAG_DISABLED) != 0;

                if was_capped || was_disabled {
                    if !self.saved_proxies.iter().any(|s| s.slot == slot) {
                        self.saved_proxies.push(SavedProxy {
                            slot,
                            was_capped,
                            was_disabled,
                        });
                    }
                    if was_capped {
                        proxy_set_is_capped(proxy, 0);
                        status.proxies_uncapped += 1;
                    }
                    if was_disabled {
                        let new_flags = engine::rd::<u16>(proxy + PROXY_FLAGS_U16) & !FLAG_DISABLED;
                        ptr::write_volatile((proxy + PROXY_FLAGS_U16) as *mut u16, new_flags);
                        status.proxies_enabled += 1;
                    }
                }

                let load_state = engine::rd::<u8>(proxy + PROXY_LOAD_STATE);
                if load_state < STATE_FULL_LOAD {
                    proxy_set_requested_state(proxy, REQUESTER_SCRIPT, STATE_FULL_LOAD, 0);
                } else {
                    status.proxies_loaded += 1;
                }
            }
        }

        status
    }

    /// Releases our active interior tracking and restores any capped/disabled proxy flags we cleared.
    pub fn release(&mut self, _g: &Game<'_>) -> u32 {
        let mut restored = 0u32;
        if let Some(id) = self.pinned_interior_id.take() {
            viper::log!("jasons-house: released interior id {id:#x}");
            restored += 1;
        }
        let saved = core::mem::take(&mut self.saved_proxies);
        if saved.is_empty() || !self.rva_verified() {
            return restored;
        }
        let Some(pool) = read_proxy_pool() else {
            return restored;
        };
        // SAFETY: validated pool slot pointers.
        unsafe {
            for s in saved {
                let Some(proxy) = pool.slot_ptr(s.slot) else {
                    continue;
                };
                if s.was_capped {
                    proxy_set_is_capped(proxy, 1);
                }
                if s.was_disabled {
                    let cur = engine::rd::<u16>(proxy + PROXY_FLAGS_U16);
                    ptr::write_volatile((proxy + PROXY_FLAGS_U16) as *mut u16, cur | FLAG_DISABLED);
                }
                restored += 1;
            }
        }
        restored
    }

    /// Read-only diagnostics for Jason's house interior handle and all nearby `CInteriorProxy` slots.
    pub fn diagnose(&mut self, g: &Game<'_>) -> (u32, u32, Vec<ProxyDiag>) {
        let at_anchor = native_get_interior_at_coords(g, HOUSE_INTERIOR_ANCHOR);
        let at_floor = native_get_interior_at_coords(g, HOUSE_INTERIOR_FLOOR);
        let mut out = Vec::new();
        let Some(pool) = read_proxy_pool() else {
            return (at_anchor, at_floor, out);
        };
        let r2 = INTERIOR_PROXY_SEARCH_RADIUS_M * INTERIOR_PROXY_SEARCH_RADIUS_M;

        // SAFETY: read-only inspection with `plausible` checks.
        unsafe {
            for slot in 0..pool.count {
                let Some(proxy) = pool.slot_ptr(slot) else {
                    continue;
                };
                let pos = read_proxy_pos(proxy);
                let name_hash = engine::rd::<u64>(proxy + PROXY_NAME_HASH);
                let hash_matches = (name_hash as u32) == JASONS_HOUSE_INTERIOR_HASH;
                let near_house = dist_sq(pos, HOUSE_INTERIOR_ANCHOR) <= r2
                    || dist_sq(pos, HOUSE_INTERIOR_FLOOR) <= r2;
                if !hash_matches && !near_house {
                    continue;
                }
                let flags = engine::rd::<u16>(proxy + PROXY_FLAGS_U16);
                let load_state = engine::rd::<u8>(proxy + PROXY_LOAD_STATE);
                let cap_flags = engine::rd::<u8>(proxy + PROXY_CAP_FLAGS);
                let es_count = (engine::rd::<u32>(proxy + PROXY_ENTITY_SET_COUNT) as usize)
                    .min(MAX_ENTITY_SETS_LOG);
                let es_ptr = engine::rd::<usize>(proxy + PROXY_ENTITY_SET_PTR);
                let mut entity_sets = Vec::new();
                if es_count > 0 && engine::plausible(es_ptr) {
                    for i in 0..es_count {
                        entity_sets.push(engine::rd::<u32>(es_ptr + i * 4));
                    }
                }
                out.push(ProxyDiag {
                    slot,
                    name_hash,
                    pos,
                    dist_m: pos.distance(HOUSE_INTERIOR_ANCHOR),
                    flags,
                    is_capped: (flags & FLAG_CAPPED) != 0 || (cap_flags & CAP_FLAG_CAP_REQ) != 0,
                    is_disabled: (flags & FLAG_DISABLED) != 0,
                    load_state,
                    cap_flags,
                    entity_sets,
                });
            }
        }
        (at_anchor, at_floor, out)
    }
}

struct ProxyPool {
    base: usize,
    stride: usize,
    count: usize,
    slot_flags: usize,
    live_mask: u32,
}

impl ProxyPool {
    unsafe fn slot_ptr(&self, slot: usize) -> Option<usize> {
        if slot >= self.count {
            return None;
        }
        let flags = engine::rd::<u32>(self.slot_flags + slot * 4);
        if (self.live_mask & !flags) != 0 {
            return None;
        }
        let ptr = self.base.checked_add(slot.checked_mul(self.stride)?)?;
        engine::plausible(ptr).then_some(ptr)
    }
}

fn read_proxy_pool() -> Option<ProxyPool> {
    let pool_ptr_addr = game_addr(RVA_INTERIOR_PROXY_POOL);
    if !engine::plausible(pool_ptr_addr) {
        return None;
    }
    // SAFETY: verified `g_InteriorProxyPool` global pointer to `InteriorProxyPool`.
    unsafe {
        let pool = engine::rd::<usize>(pool_ptr_addr);
        if !engine::plausible(pool) {
            return None;
        }
        let base = engine::rd::<usize>(pool);
        let stride = engine::rd::<u32>(pool + 0x08) as usize;
        let count = engine::rd::<u32>(pool + 0x0C) as usize;
        let slot_flags = engine::rd::<usize>(pool + 0x28);
        let live_mask = engine::rd::<u32>(pool + 0x30);
        if !engine::plausible(base)
            || !engine::plausible(slot_flags)
            || !(MIN_PROXY_STRIDE..=MAX_PROXY_STRIDE).contains(&stride)
            || count == 0
            || count > MAX_PROXY_SLOTS
        {
            return None;
        }
        Some(ProxyPool {
            base,
            stride,
            count,
            slot_flags,
            live_mask,
        })
    }
}

unsafe fn read_proxy_pos(proxy: usize) -> Vec3 {
    let x = engine::rd::<f32>(proxy + PROXY_POS);
    let y = engine::rd::<f32>(proxy + PROXY_POS + 4);
    let z = engine::rd::<f32>(proxy + PROXY_POS + 8);
    Vec3::new(x, y, z)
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
    // SAFETY: `addr` is inside the mapped game image.
    let actual = unsafe { ptr::read_unaligned(addr as *const [u8; 4]) };
    actual == expected
}

fn verify_interior_prologues() -> bool {
    check_prologue(RVA_PROXY_SET_IS_CAPPED, PROLOGUE_PROXY_SET_IS_CAPPED)
        && check_prologue(RVA_PROXY_SET_REQUESTED_STATE, PROLOGUE_PROXY_SET_REQUESTED_STATE)
}

unsafe fn proxy_set_is_capped(proxy: usize, capped: u8) {
    let f: extern "C" fn(usize, u8) -> usize =
        core::mem::transmute(game_addr(RVA_PROXY_SET_IS_CAPPED));
    let _ = f(proxy, capped);
}

unsafe fn proxy_set_requested_state(proxy: usize, requester: u32, state: u8, immediate: u8) {
    let f: extern "C" fn(usize, u32, u8, u8) =
        core::mem::transmute(game_addr(RVA_PROXY_SET_REQUESTED_STATE));
    f(proxy, requester, state, immediate);
}

fn native_get_interior_at_coords(g: &Game<'_>, pos: Vec3) -> u32 {
    let mut a = Args::new();
    a.f32(pos.x).f32(pos.y).f32(pos.z);
    // SAFETY: `INTERIOR::GET_INTERIOR_AT_COORDS(f32, f32, f32) -> i32`.
    unsafe { g.call_by_hash(NATIVE_GET_INTERIOR_AT_COORDS, &a, 1) }
        .map(|r| r.u32())
        .unwrap_or(0)
}

fn native_is_interior_ready(id: u32) -> bool {
    let mut a = Args::new();
    a.u32(id);
    // SAFETY: verified `IS_INTERIOR_READY` command in `viper_rt::layout::game`.
    unsafe { viper_rt::command::call(&viper_rt::layout::game::IS_INTERIOR_READY, &a, 1) }.bool()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interior_constants_match_verified_ida_spec() {
        assert_eq!(JASONS_HOUSE_INTERIOR_HASH, 0x4905_FBC6);
        assert_eq!(FLAG_CAPPED, 0x2000);
        assert_eq!(FLAG_DISABLED, 0x8000);
        assert_eq!(CAP_FLAG_CAP_REQ, 0x10);
    }
}
