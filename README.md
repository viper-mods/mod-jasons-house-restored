# Jason's House Restored

Restores Jason's Leonida Keys stilt house (`Key Lento`) as a fully usable, peaceful safehouse after Chapter 1 — without police surveillance and without ever modifying save-persisted story progression flags (`g_StoryFlagTable`).

## Features

- **100% Story-Safe & Mission-Aware** — Never mutates story flags. Automatically pauses door overrides and surveillance suppression whenever a story mission (`MOD_CONTROLLER`) is active (toggleable via `Pause During Missions`, ON by default).
- **Real `CDoorSystem` Slot-12 Door Unlocking** — Discovers every door object within `28 m` of Jason's house and clears lock/seal/barricade/freeze flags strictly in priority layer `12` (`clear_lower = 0`), leaving vanilla/story lock layers `0..11` intact and cleanly reverting on toggle off, mission start, or unload. Includes a `[E] / D-Pad Right` porch-to-interior fallback warp.
- **Interior Proxy Uncapping & Pinning** — Keeps Jason's Stilt House interior (`0x4905FBC6` / dynamic lookup at `(-2351.63, -5522.83, 8.42)`) uncapped, enabled, and pinned in memory when you are within `100 m`, and unpins cleanly when you leave (`> 140 m`).
- **Post-Chapter 1 Police Surveillance Sweep** — Periodically clears law-enforcement watchers, undercover/dirty cops, and emergency cruisers within the configurable sweep radius (default `95 m`, armed `< 160 m`), while protecting the player's current car and saved driveway vehicle.
- **Zero-Heat Home Safe Zone** — While inside the home zone, saves your prior `ignored_by_police` state, prevents surveillance wanted stars, and restores your exact prior police state the instant you leave or disable the mod.
- **Full Lived-In Safehouse Suite** (in-game menu `Alt+J`, rebindable + interactive `[E] / D-Pad Right` prompts inside the house):
  - **Bed Sleep & Save** — Advance `+8 hours`, full health + body armor, and trigger game autosave.
  - **Wardrobe** — Save and re-equip 3 persistent outfit slots (plus quick clothing editor).
  - **Weapon & Ammo Stash** — Refill ammo for all carried weapons + save and restore your personal weapon loadout.
  - **Driveway Vehicle Persistence** — Park any vehicle in Jason's driveway (`(-2340.30, -5543.80, 3.00)`); it respawns automatically whenever you return and is exempt from the surveillance sweep.
  - **Safehouse Map Blip & Fast Travel** — Toggleable map icon and 1-click travel to the driveway or inside the house.
  - **Dump House State Diagnostics** — Logs live interior ID, capped/disabled flags, active entity sets, door hashes + lock slots, nearby peds/vehicles, and active script threads to `viper.log`.

## Controls

| Action | Default Binding |
|---|---|
| Open Jason's House menu | `Alt+J` (rebindable in Launcher Key Bindings) |
| Interact at porch / bed / wardrobe / stash | `E` or Controller `D-Pad Right` |

## Configuration

Configure directly in the VIper Launcher (**Settings** button on the mod card), in-game via `Alt+J`, or in `mods/viper_jasons_house_restored.toml`:

```toml
[keys]
menu = "Alt+J"

[mod]
restore_house = true
surveillance_sweep = true
zero_heat_zone = true
pause_during_missions = true
show_blip = true
interact_prompts = true
sweep_radius_m = 95
```
