//! Jason's House Restored (`jasons-house-restored`):
//! Restores Jason's Leonida Keys stilt house as a peaceful, full-featured safehouse after
//! Chapter 1 without police surveillance and without touching save-persisted story flags.

#![cfg_attr(not(test), no_std)]
extern crate alloc;

mod config;
mod doors;
mod interiors;
mod safehouse;
mod surveillance;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::ToString;
use alloc::vec::Vec;
use core::cell::RefCell;

use viper::appearance::{Item as OutfitItem, Outfit};
use viper::controls;
use viper::menu::{Event, Menu, MenuHandler, Page, Row};
use viper::{Args, Blip, Chord, Flow, Game, Key, Mod, Result};

use crate::config::{
    Config, DOOR_ARM_RADIUS_M, DOOR_SCAN_CENTER, DOOR_SCAN_RADIUS_M, HOUSE_INTERIOR_ANCHOR,
    INTERIOR_PIN_RADIUS_M, INTERIOR_UNPIN_RADIUS_M, SURVEILLANCE_ARM_RADIUS_M, SURVEILLANCE_CENTER,
    SWEEP_RADIUS_STEP_M,
};
use crate::doors::DoorRestorer;
use crate::interiors::InteriorRestorer;
use crate::safehouse::InteractSpot;
use crate::surveillance::{
    apply_safe_zone_action, collect_leo_vehicle_hashes, is_mission_active, sweep_surveillance,
    SafeZoneAction, SafeZoneState,
};

/// Cooldown (ms) between proximity `[E]` triggers to prevent double-firing.
const INTERACT_COOLDOWN_MS: u64 = 1200;

struct State {
    cfg: Config,
    doors: DoorRestorer,
    interiors: InteriorRestorer,
    safe_zone: SafeZoneState,
    leo_veh_hashes: Vec<u64>,
    leo_veh_cached: bool,
    blip: Option<Blip>,
    mission_paused: bool,
    driveway_spawned: bool,
    total_peds_swept: u32,
    total_vehs_swept: u32,
    last_doors_unlocked: u32,
    last_tracked_doors: usize,
    last_proxies_logged: u32,
    last_door_scan_ms: u64,
    menu_open: bool,
    active_spot: Option<InteractSpot>,
    interact_was_down: bool,
    last_interact_ms: u64,
    wardrobe_before: Option<Outfit>,
    wardrobe_items: Vec<OutfitItem>,
}

impl State {
    fn new(cfg: Config) -> Self {
        Self {
            cfg,
            doors: DoorRestorer::new(),
            interiors: InteriorRestorer::new(),
            safe_zone: SafeZoneState::new(),
            leo_veh_hashes: Vec::new(),
            leo_veh_cached: false,
            blip: None,
            mission_paused: false,
            driveway_spawned: false,
            total_peds_swept: 0,
            total_vehs_swept: 0,
            last_doors_unlocked: 0,
            last_tracked_doors: 0,
            last_proxies_logged: 0,
            last_door_scan_ms: 0,
            menu_open: false,
            active_spot: None,
            interact_was_down: false,
            last_interact_ms: 0,
            wardrobe_before: None,
            wardrobe_items: Vec::new(),
        }
    }
}

type Shared = Rc<RefCell<State>>;

viper::register!(register);

fn register(m: &mut Mod) {
    m.author("VIper Community").description(
        "Restores Jason's Keys house after Chapter 1 without police surveillance (slot-12 door unlock, interior pin, Zero-Heat safe zone, full safehouse suite)",
    );

    let initial_cfg = Config::from_mod(m);
    let state: Shared = Rc::new(RefCell::new(State::new(initial_cfg)));

    let s = state.clone();
    m.on_start(move |g| {
        {
            let mut st = s.borrow_mut();
            let show_blip = st.cfg.show_blip;
            safehouse::refresh_blip(g, show_blip, &mut st.blip);
            viper::log!(
                "jasons-house: v0.1.0 started (restore={}, sweep={}@{}m, zero_heat={}, mission_guard={}, blip={})",
                st.cfg.restore_house,
                st.cfg.surveillance_sweep,
                st.cfg.sweep_radius_m,
                st.cfg.zero_heat_zone,
                st.cfg.pause_during_missions,
                st.cfg.show_blip
            );
        }

        // Core 500 ms tick: mission guard, interior pin/uncap, door slot-12 unlock, surveillance sweep & safe zone.
        let s_core = s.clone();
        g.every(500, move |g| {
            core_tick(g, &s_core);
            Ok(Flow::Continue)
        });

        // Driveway vehicle persistence check (every 2000 ms).
        let s_drive = s.clone();
        g.every(2000, move |g| {
            let mut st = s_drive.borrow_mut();
            if st.cfg.restore_house && !st.mission_paused {
                safehouse::driveway_tick(g, &mut st.driveway_spawned);
            }
            Ok(Flow::Continue)
        });

        // Interactive proximity prompts & controller D-Pad Right / E detection (every 30 ms).
        let s_prox = s.clone();
        g.every(30, move |g| {
            proximity_tick(g, &s_prox);
            Ok(Flow::Continue)
        });

        Ok(())
    });

    let s = state.clone();
    m.on_unload(move |g| {
        let mut st = s.borrow_mut();
        let restored_doors = st.doors.restore_all();
        let restored_interiors = st.interiors.release(g);
        if let Some(prior) = st.safe_zone.force_exit() {
            apply_safe_zone_action(g, SafeZoneAction::ExitAndRestore { prior_ignored: prior });
        }
        safehouse::refresh_blip(g, false, &mut st.blip);
        if st.active_spot.take().is_some() {
            let _ = g.clear_help_text();
        }
        if let Some(o) = st.wardrobe_before.take() {
            o.release(g);
        }
        st.wardrobe_items.clear();
        viper::log!(
            "jasons-house: unloaded cleanly (restored_doors={restored_doors}, restored_interiors={restored_interiors})"
        );
        Ok(())
    });

    // Primary in-game menu (Alt+J, rebindable in Launcher Key Bindings).
    m.menu(Chord::new(Key::J).alt(), HouseMenu { state: state.clone() });

    // Contextual interact key (`E`, rebindable) for porch warp / bed / wardrobe / stash.
    let s_interact = state.clone();
    m.action("house_interact", Key::E, move |g| {
        try_interact_spot(g, &s_interact, "Key::E");
        Ok(())
    });

    // Unbound diagnostic action (bindable or callable via debugctl `action jasons_house_diag`).
    let s_diag = state.clone();
    m.action("jasons_house_diag", viper::Binding::unbound(), move |g| {
        let mut st = s_diag.borrow_mut();
        if !st.leo_veh_cached {
            st.leo_veh_hashes = collect_leo_vehicle_hashes(g);
            st.leo_veh_cached = true;
        }
        let r = st.cfg.sweep_radius_f32();
        let State {
            ref mut doors,
            ref mut interiors,
            ref leo_veh_hashes,
            ..
        } = *st;
        safehouse::dump_house_diagnostics(g, doors, interiors, r, leo_veh_hashes)
    });

    // Useful console / debug commands.
    let s_cmd = state.clone();
    m.command("jasons_house_diag", "log Jason's house interior, doors, and surveillance diagnostics", move |g, _| {
        let mut st = s_cmd.borrow_mut();
        if !st.leo_veh_cached {
            st.leo_veh_hashes = collect_leo_vehicle_hashes(g);
            st.leo_veh_cached = true;
        }
        let r = st.cfg.sweep_radius_f32();
        let State {
            ref mut doors,
            ref mut interiors,
            ref leo_veh_hashes,
            ..
        } = *st;
        safehouse::dump_house_diagnostics(g, doors, interiors, r, leo_veh_hashes)?;
        Ok(Args::new().with("diagnostics logged"))
    });

    m.command("jasons_house_go", "fast travel to Jason's house driveway", |g, _| {
        safehouse::fast_travel_driveway(g)?;
        Ok(Args::new().with("at Jason's House driveway"))
    });

    m.command("jasons_house_inside", "fast travel inside Jason's house", |g, _| {
        safehouse::fast_travel_interior(g)?;
        Ok(Args::new().with("inside Jason's House"))
    });
}

// ---- Core 500 ms restoration & surveillance loop ------------------------------------------------

fn core_tick(g: &Game<'_>, shared: &Shared) {
    let Ok(me) = g.player() else { return };
    let Ok(player_pos) = me.position() else { return };
    let now = g.now_ms();

    let (cfg, was_paused) = {
        let st = shared.borrow();
        (st.cfg, st.mission_paused)
    };

    let mission_now = cfg.pause_during_missions && is_mission_active(g);
    if mission_now != was_paused {
        shared.borrow_mut().mission_paused = mission_now;
        if mission_now {
            viper::log!("jasons-house: active story mission detected — pausing overrides cleanly");
        } else {
            viper::log!("jasons-house: story mission ended — resuming house restoration");
        }
    }

    let active = cfg.restore_house && !mission_now;
    if !active {
        let mut st = shared.borrow_mut();
        let _ = st.doors.restore_all();
        let _ = st.interiors.release(g);
        if let Some(prior) = st.safe_zone.force_exit() {
            apply_safe_zone_action(g, SafeZoneAction::ExitAndRestore { prior_ignored: prior });
        }
        return;
    }

    let dist_house = player_pos.distance(HOUSE_INTERIOR_ANCHOR);
    let dist_zone = player_pos.distance(SURVEILLANCE_CENTER);
    let sweep_radius = cfg.sweep_radius_f32();

    // 1. Interior proxy uncapping, un-disabling & pinning (with hysteresis 100 m / 140 m).
    {
        let mut st = shared.borrow_mut();
        if dist_house <= INTERIOR_PIN_RADIUS_M {
            let status = st.interiors.ensure_loaded(g);
            if status.proxies_uncapped > 0
                || status.proxies_enabled > 0
                || (status.proxies_in_range > 0 && status.proxies_in_range != st.last_proxies_logged)
            {
                st.last_proxies_logged = status.proxies_in_range;
                viper::log!(
                    "jasons-house: interior active (id={:#x} ready={} proxies={} loaded={} uncapped={} enabled={})",
                    status.pinned_interior_id,
                    status.interior_ready,
                    status.proxies_in_range,
                    status.proxies_loaded,
                    status.proxies_uncapped,
                    status.proxies_enabled
                );
            }
        } else if dist_house > INTERIOR_UNPIN_RADIUS_M && st.interiors.pinned_id().is_some() {
            st.interiors.release(g);
            st.last_proxies_logged = 0;
        }
    }

    // 2. Real `CDoorSystem` slot-12 door unlocking every 1000 ms while within 60 m.
    if dist_house <= DOOR_ARM_RADIUS_M {
        let mut st = shared.borrow_mut();
        if now.saturating_sub(st.last_door_scan_ms) >= 1000 {
            st.last_door_scan_ms = now;
            let summary = st
                .doors
                .unlock_around(g, DOOR_SCAN_CENTER, DOOR_SCAN_RADIUS_M);
            st.last_doors_unlocked = summary.unlocked_now;
            if summary.unlocked_this_pass > 0 || summary.total_tracked != st.last_tracked_doors {
                st.last_tracked_doors = summary.total_tracked;
                viper::log!(
                    "jasons-house: CDoorSystem slot-12 active on {}/{} door(s) (newly_unlocked={}, tracked={}, fallback={})",
                    summary.unlocked_now,
                    summary.doors_in_range,
                    summary.unlocked_this_pass,
                    summary.total_tracked,
                    summary.used_native_fallback
                );
            }
        }
    }

    // 3. Police surveillance sweep (armed whenever player is within 160 m of Jason's house).
    if cfg.surveillance_sweep && dist_zone <= SURVEILLANCE_ARM_RADIUS_M {
        let leo_hashes = {
            let mut st = shared.borrow_mut();
            if !st.leo_veh_cached {
                st.leo_veh_hashes = collect_leo_vehicle_hashes(g);
                st.leo_veh_cached = true;
                viper::log!(
                    "jasons-house: cached {} police/surveillance vehicle models from catalog",
                    st.leo_veh_hashes.len()
                );
            }
            st.leo_veh_hashes.clone()
        };
        let protected_driveway = safehouse::load_driveway_car(g).map(|c| c.at);
        let swept = sweep_surveillance(g, sweep_radius, protected_driveway, &leo_hashes);
        if swept.peds_removed > 0 || swept.vehicles_removed > 0 {
            let mut st = shared.borrow_mut();
            st.total_peds_swept = st.total_peds_swept.saturating_add(swept.peds_removed);
            st.total_vehs_swept = st.total_vehs_swept.saturating_add(swept.vehicles_removed);
            viper::log!(
                "jasons-house: surveillance sweep removed {} ped(s) & {} cruiser(s) (totals: {} peds, {} vehs)",
                swept.peds_removed,
                swept.vehicles_removed,
                st.total_peds_swept,
                st.total_vehs_swept
            );
        }
    }

    // 4. Zero-Heat Home Safe Zone (saves exact prior `ignored_by_police` on entry, restores on exit).
    let should_protect = cfg.zero_heat_zone && dist_zone <= sweep_radius;
    let action = {
        let mut st = shared.borrow_mut();
        let cur_ignored = if should_protect && !st.safe_zone.is_active() {
            me.ignored_by_police().unwrap_or(false)
        } else {
            false
        };
        st.safe_zone.evaluate(should_protect, cur_ignored)
    };
    apply_safe_zone_action(g, action);
}

// ---- Interactive proximity spots (`[E]` / Controller `D-Pad Right`) -----------------------------

fn proximity_tick(g: &Game<'_>, shared: &Shared) {
    let (enabled, menu_open) = {
        let st = shared.borrow();
        (st.cfg.restore_house && st.cfg.interact_prompts && !st.mission_paused, st.menu_open)
    };

    if !enabled || menu_open {
        let mut st = shared.borrow_mut();
        st.interact_was_down = false;
        if st.active_spot.take().is_some() {
            let _ = g.clear_help_text();
        }
        return;
    }

    let Ok(me) = g.player() else { return };
    if me.vehicle().ok().flatten().is_some() {
        let mut st = shared.borrow_mut();
        st.interact_was_down = false;
        if st.active_spot.take().is_some() {
            let _ = g.clear_help_text();
        }
        return;
    }

    let Ok(pos) = me.position() else { return };
    let spot = safehouse::detect_interact_spot(pos, safehouse::custom_bed_pos(g));

    let mut trigger_spot: Option<(InteractSpot, &'static str)> = None;
    {
        let mut st = shared.borrow_mut();
        if spot != st.active_spot {
            st.active_spot = spot;
            match spot {
                Some(s) => {
                    let _ = g.help_text_until_cleared(s.prompt());
                }
                None => {
                    let _ = g.clear_help_text();
                }
            }
        }

        let key_e =
            viper::host::focused_window().is_some() && viper::host::async_key_down(b'E' as i32);
        let pad_ctx =
            controls::pressed(g, controls::CONTEXT) || controls::just_pressed(g, controls::CONTEXT);
        let down = key_e || pad_ctx;
        if down && !st.interact_was_down {
            if let Some(s) = spot {
                let now = g.now_ms();
                if now.saturating_sub(st.last_interact_ms) >= INTERACT_COOLDOWN_MS {
                    st.last_interact_ms = now;
                    st.active_spot = None;
                    trigger_spot = Some((s, if key_e { "Key::E" } else { "D-Pad Right" }));
                }
            }
        }
        st.interact_was_down = down;
    }

    if let Some((s, via)) = trigger_spot {
        execute_interact_spot(g, s, via);
    }
}

fn try_interact_spot(g: &Game<'_>, shared: &Shared, via: &'static str) {
    let spot = {
        let st = shared.borrow();
        if !st.cfg.restore_house || !st.cfg.interact_prompts || st.mission_paused || st.menu_open {
            return;
        }
        let Ok(me) = g.player() else { return };
        if me.vehicle().ok().flatten().is_some() {
            return;
        }
        let Ok(pos) = me.position() else { return };
        safehouse::detect_interact_spot(pos, safehouse::custom_bed_pos(g))
    };

    let Some(s) = spot else { return };
    let now = g.now_ms();
    {
        let mut st = shared.borrow_mut();
        if now.saturating_sub(st.last_interact_ms) < INTERACT_COOLDOWN_MS {
            return;
        }
        st.last_interact_ms = now;
        st.active_spot = None;
    }
    execute_interact_spot(g, s, via);
}

fn execute_interact_spot(g: &Game<'_>, spot: InteractSpot, via: &str) {
    let _ = g.clear_help_text();
    viper::log!("jasons-house: interact spot '{}' triggered via {via}", spot.label());
    let res = match spot {
        InteractSpot::PorchEnter => safehouse::warp_porch_to_interior(g),
        InteractSpot::InteriorExit => safehouse::warp_interior_to_porch(g),
        InteractSpot::BedSleep => safehouse::sleep_and_save(g),
        InteractSpot::Wardrobe => {
            g.notify("Open Jason's House menu (Alt+J) -> Wardrobe to switch outfits")
        }
        InteractSpot::WeaponStash => safehouse::heal_and_refill_ammo(g),
    };
    if let Err(e) = res {
        let _ = g.notify(&format!("Jason's House: {e}"));
    }
}

// ---- In-Game Menu (`Alt+J`, rebindable) ---------------------------------------------------------

const PAGE_MAIN: u32 = 0;
const PAGE_WARDROBE: u32 = 1;
const PAGE_CLOTHES: u32 = 2;
const PAGE_STASH: u32 = 3;

const ROW_RESTORE: usize = 0;
const ROW_SWEEP: usize = 1;
const ROW_ZERO_HEAT: usize = 2;
const ROW_MISSION_GUARD: usize = 3;
const ROW_SWEEP_RADIUS: usize = 4;
const ROW_BLIP: usize = 5;
const ROW_PROMPTS: usize = 6;
const ROW_SLEEP: usize = 7;
const ROW_WARDROBE: usize = 8;
const ROW_STASH: usize = 9;
const ROW_PARK_CAR: usize = 10;
const ROW_CLEAR_CAR: usize = 11;
const ROW_RECORD_BED: usize = 12;
const ROW_FT_DRIVEWAY: usize = 13;
const ROW_FT_INTERIOR: usize = 14;
const ROW_DUMP_DIAG: usize = 15;

const W_CLOTHES: usize = 0;
const W_SAVE_1: usize = 1;
const W_WEAR_1: usize = 2;
const W_SAVE_2: usize = 3;
const W_WEAR_2: usize = 4;
const W_SAVE_3: usize = 5;
const W_WEAR_3: usize = 6;

const S_REFILL: usize = 0;
const S_SAVE_LOADOUT: usize = 1;
const S_RESTORE_LOADOUT: usize = 2;

struct HouseMenu {
    state: Shared,
}

impl HouseMenu {
    fn main_page(&self, g: &Game<'_>) -> Page {
        let st = self.state.borrow();
        let cfg = st.cfg;
        let car_detail = match safehouse::load_driveway_car(g) {
            Some(c) => format!("{:#x}", c.model),
            None => "none".to_string(),
        };
        let status_detail = if !cfg.restore_house {
            "Off".to_string()
        } else if st.mission_paused {
            "Paused (Mission)".to_string()
        } else if st.safe_zone.is_active() {
            "Home Safe Zone".to_string()
        } else {
            format!("{} doors", st.last_doors_unlocked)
        };
        let sweep_detail = format!("{} peds / {} cars", st.total_peds_swept, st.total_vehs_swept);
        let stash_count = safehouse::saved_weapon_loadout(g).len();

        let rows = alloc::vec![
            Row::toggle("Restore Jason's House", cfg.restore_house)
                .detail(status_detail)
                .description("Master switch: unlock doors (slot 12), pin interior, sweep surveillance"),
            Row::toggle("Police Surveillance Sweep", cfg.surveillance_sweep)
                .detail(sweep_detail)
                .description("Clear law-enforcement watchers & cruisers near Jason's house"),
            Row::toggle("Zero-Heat Home Safe Zone", cfg.zero_heat_zone)
                .description("Ignore police & clear wanted stars while home; restores prior state on exit"),
            Row::toggle("Pause During Missions", cfg.pause_during_missions)
                .description("Story-safe guard: auto-suspend while a story mission is active (never edits story flags)"),
            Row::action("Surveillance & Safe Zone Radius")
                .detail(format!("{} m", cfg.sweep_radius_m))
                .description("Press Enter to step radius (50-150 m, default 95 m)"),
            Row::toggle("Safehouse Map Blip", cfg.show_blip)
                .description("Show Jason's House icon on the map"),
            Row::toggle("In-House [E] Prompts", cfg.interact_prompts)
                .description("Porch warp, Bed Sleep & Save, Wardrobe, and Weapon Stash prompts"),
            Row::action("Bed: Sleep & Save (+8h)")
                .description("Advance 8 hours, full heal + body armor, trigger autosave"),
            Row::submenu("Wardrobe (3 Outfit Slots)")
                .description("Save/wear 3 persistent house outfits or edit current clothes"),
            Row::submenu("Weapon & Ammo Stash")
                .detail(format!("{stash_count} saved"))
                .description("Refill ammo for all carried weapons or save/restore weapon loadout"),
            Row::action("Park Current Car in Driveway")
                .detail(car_detail)
                .description("Persists this vehicle at Jason's driveway & protects it from sweep"),
            Row::action("Clear Saved Driveway Car")
                .description("Forget the saved driveway vehicle"),
            Row::action("Set Bed Spot Here")
                .description("Move the [E] Bed Sleep prompt to where you're standing inside"),
            Row::action("Fast Travel: Driveway")
                .detail("Key Lento")
                .description("Teleport to Jason's driveway (-2340.3, -5543.8, 3.0)"),
            Row::action("Fast Travel: Inside House")
                .detail("Stilt House")
                .description("Teleport inside Jason's Keys stilt house (-2351.6, -5522.8, 8.4)"),
            Row::action("Dump House State Diagnostics")
                .description("Logs interior ID, entity sets, door slots, nearby peds/cars & scripts to viper.log"),
        ];

        Page::new(PAGE_MAIN, "Jason's House Restored", rows)
    }

    fn wardrobe_page(&self, g: &Game<'_>) -> Page {
        let slot_detail = |slot: u8| {
            let n = safehouse::outfit_slot_items(g, slot).len();
            if n == 0 {
                "empty".to_string()
            } else {
                format!("{n} items")
            }
        };
        let rows = alloc::vec![
            Row::submenu("Quick Clothes (Remove Items)")
                .description("Take off individual clothing items or restore"),
            Row::action("Save Outfit -> Slot 1").detail(slot_detail(1)),
            Row::action("Wear Outfit Slot 1").detail(slot_detail(1)),
            Row::action("Save Outfit -> Slot 2").detail(slot_detail(2)),
            Row::action("Wear Outfit Slot 2").detail(slot_detail(2)),
            Row::action("Save Outfit -> Slot 3").detail(slot_detail(3)),
            Row::action("Wear Outfit Slot 3").detail(slot_detail(3)),
        ];
        Page::new(PAGE_WARDROBE, "Jason's Wardrobe", rows)
    }

    fn clothes_page(&self, g: &Game<'_>) -> Result<Page> {
        let me = g.player()?;
        let cur = Outfit::of(g, &me)?;
        let items = cur.items(g);
        {
            let mut st = self.state.borrow_mut();
            if let Some(old) = st.wardrobe_before.replace(cur) {
                old.release(g);
            }
            st.wardrobe_items = items.clone();
        }
        let mut rows: Vec<Row> = items
            .iter()
            .map(|it| {
                Row::action(format!("Remove {:08X}", it.hash))
                    .detail(format!("var {}", it.variant))
            })
            .collect();
        rows.push(
            Row::action("Restore Original Outfit")
                .description("Put back the outfit you wore when opening this page"),
        );
        Ok(Page::new(PAGE_CLOTHES, "Quick Clothes", rows))
    }

    fn stash_page(&self, g: &Game<'_>) -> Page {
        let count = safehouse::saved_weapon_loadout(g).len();
        let rows = alloc::vec![
            Row::action("Heal & Refill All Ammo")
                .description("Full health + body armor + max ammo for every carried weapon"),
            Row::action("Save Current Weapon Loadout")
                .detail(format!("{count} saved"))
                .description("Save all carried weapons and ammo counts to Jason's stash"),
            Row::action("Restore Saved Weapon Loadout")
                .detail(format!("{count} saved"))
                .description("Equip all weapons saved in Jason's stash"),
        ];
        Page::new(PAGE_STASH, "Weapon & Ammo Stash", rows)
    }
}

impl MenuHandler for HouseMenu {
    fn open(&mut self, g: &Game<'_>) -> Result<Page> {
        {
            let mut st = self.state.borrow_mut();
            st.menu_open = true;
            if st.active_spot.take().is_some() {
                let _ = g.clear_help_text();
            }
        }
        Ok(self.main_page(g))
    }

    fn closed(&mut self, g: &Game<'_>) {
        let mut st = self.state.borrow_mut();
        st.menu_open = false;
        if let Some(o) = st.wardrobe_before.take() {
            o.release(g);
        }
        st.wardrobe_items.clear();
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        match event {
            Event::Toggled {
                page: PAGE_MAIN,
                row,
                on,
            } => {
                let mut refresh = false;
                {
                    let mut st = self.state.borrow_mut();
                    match row {
                        ROW_RESTORE => {
                            st.cfg.restore_house = on;
                            if !on {
                                let _ = st.doors.restore_all();
                                let _ = st.interiors.release(g);
                                if let Some(prior) = st.safe_zone.force_exit() {
                                    apply_safe_zone_action(
                                        g,
                                        SafeZoneAction::ExitAndRestore { prior_ignored: prior },
                                    );
                                }
                            }
                            refresh = true;
                        }
                        ROW_SWEEP => {
                            st.cfg.surveillance_sweep = on;
                        }
                        ROW_ZERO_HEAT => {
                            st.cfg.zero_heat_zone = on;
                            if !on {
                                if let Some(prior) = st.safe_zone.force_exit() {
                                    apply_safe_zone_action(
                                        g,
                                        SafeZoneAction::ExitAndRestore { prior_ignored: prior },
                                    );
                                }
                            }
                        }
                        ROW_MISSION_GUARD => {
                            st.cfg.pause_during_missions = on;
                        }
                        ROW_BLIP => {
                            st.cfg.show_blip = on;
                            safehouse::refresh_blip(g, on, &mut st.blip);
                        }
                        ROW_PROMPTS => {
                            st.cfg.interact_prompts = on;
                            if !on && st.active_spot.take().is_some() {
                                let _ = g.clear_help_text();
                            }
                        }
                        _ => {}
                    }
                    st.cfg.save(g);
                }
                if refresh {
                    let p = self.main_page(g);
                    if let Some(page) = menu.page_mut() {
                        page.set_rows(p.rows);
                    }
                }
            }
            Event::Selected {
                page: PAGE_MAIN,
                row,
            } => match row {
                ROW_SWEEP_RADIUS => {
                    {
                        let mut st = self.state.borrow_mut();
                        st.cfg.step_radius(SWEEP_RADIUS_STEP_M as i32);
                        st.cfg.save(g);
                    }
                    let p = self.main_page(g);
                    if let Some(page) = menu.page_mut() {
                        page.set_rows(p.rows);
                    }
                }
                ROW_SLEEP => {
                    menu.close();
                    safehouse::sleep_and_save(g)?;
                }
                ROW_WARDROBE => {
                    menu.push(self.wardrobe_page(g));
                }
                ROW_STASH => {
                    menu.push(self.stash_page(g));
                }
                ROW_PARK_CAR => {
                    safehouse::park_driveway_car_here(g)?;
                    let p = self.main_page(g);
                    if let Some(page) = menu.page_mut() {
                        page.set_rows(p.rows);
                    }
                }
                ROW_CLEAR_CAR => {
                    safehouse::clear_driveway_car(g)?;
                    let p = self.main_page(g);
                    if let Some(page) = menu.page_mut() {
                        page.set_rows(p.rows);
                    }
                }
                ROW_RECORD_BED => {
                    safehouse::record_bed_here(g)?;
                }
                ROW_FT_DRIVEWAY => {
                    menu.close();
                    safehouse::fast_travel_driveway(g)?;
                }
                ROW_FT_INTERIOR => {
                    menu.close();
                    safehouse::fast_travel_interior(g)?;
                }
                ROW_DUMP_DIAG => {
                    let mut st = self.state.borrow_mut();
                    if !st.leo_veh_cached {
                        st.leo_veh_hashes = collect_leo_vehicle_hashes(g);
                        st.leo_veh_cached = true;
                    }
                    let r = st.cfg.sweep_radius_f32();
                    let State {
                        ref mut doors,
                        ref mut interiors,
                        ref leo_veh_hashes,
                        ..
                    } = *st;
                    safehouse::dump_house_diagnostics(g, doors, interiors, r, leo_veh_hashes)?;
                }
                _ => {}
            },
            Event::Selected {
                page: PAGE_WARDROBE,
                row,
            } => match row {
                W_CLOTHES => {
                    menu.push(self.clothes_page(g)?);
                }
                W_SAVE_1 | W_SAVE_2 | W_SAVE_3 => {
                    let slot = match row {
                        W_SAVE_1 => 1,
                        W_SAVE_2 => 2,
                        _ => 3,
                    };
                    safehouse::save_outfit_slot(g, slot)?;
                    let p = self.wardrobe_page(g);
                    if let Some(page) = menu.page_mut() {
                        page.set_rows(p.rows);
                    }
                }
                W_WEAR_1 | W_WEAR_2 | W_WEAR_3 => {
                    let slot = match row {
                        W_WEAR_1 => 1,
                        W_WEAR_2 => 2,
                        _ => 3,
                    };
                    safehouse::wear_outfit_slot(g, slot)?;
                }
                _ => {}
            },
            Event::Selected {
                page: PAGE_CLOTHES,
                row,
            } => {
                let item = self.state.borrow().wardrobe_items.get(row).copied();
                if let Some(item) = item {
                    let me = g.player()?;
                    let edited = Outfit::of(g, &me)?;
                    if let Err(e) = edited.remove(g, item.hash) {
                        edited.release(g);
                        return Err(e);
                    }
                    let msg = format!("Removed item {:08X}", item.hash);
                    let res = edited.apply(g, &me, move |g, r| {
                        edited.release(g);
                        match r {
                            Ok(()) => g.notify(&msg),
                            Err(e) => g.notify(&format!("Wardrobe error: {e}")),
                        }
                    });
                    if res.is_err() {
                        edited.release(g);
                    }
                    res?;
                } else if let Some(before) = self.state.borrow().wardrobe_before {
                    let me = g.player()?;
                    before.apply(g, &me, move |g, r| match r {
                        Ok(()) => g.notify("Restored original outfit"),
                        Err(e) => g.notify(&format!("Wardrobe error: {e}")),
                    })?;
                }
            }
            Event::Selected {
                page: PAGE_STASH,
                row,
            } => match row {
                S_REFILL => {
                    safehouse::heal_and_refill_ammo(g)?;
                }
                S_SAVE_LOADOUT => {
                    safehouse::save_weapon_loadout(g)?;
                    let p = self.stash_page(g);
                    if let Some(page) = menu.page_mut() {
                        page.set_rows(p.rows);
                    }
                }
                S_RESTORE_LOADOUT => {
                    safehouse::restore_weapon_loadout(g)?;
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }
}
