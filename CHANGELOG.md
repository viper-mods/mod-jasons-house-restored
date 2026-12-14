# Changelog

## v0.1.0

- Initial release of **Jason's House Restored** (`jasons-house-restored`).
- Story-safe restoration of Jason's Leonida Keys stilt house after Chapter 1 with zero `g_StoryFlagTable` mutations and automatic pause during active story missions (`MOD_CONTROLLER`).
- Real `CDoorSystem` priority slot-12 door unlocking (`28 m` radius) with clean revert on toggle/mission/unload, plus `[E] / D-Pad Right` porch-to-interior fallback warp.
- `CInteriorProxy` uncapping, un-disabling, and memory pinning for Jason's house interior (`0x4905FBC6` + dynamic coordinate lookup).
- Periodic police surveillance ped & cruiser sweep (`95 m` configurable radius, armed `< 160 m`) and Zero-Heat home safe zone with exact `ignored_by_police` save/restore.
- Full safehouse suite: Bed Sleep & Save (`+8h` + heal/armor + autosave), 3-slot Wardrobe, Weapon & Ammo Stash (ammo refill + loadout save/restore), Driveway Vehicle Persistence, toggleable Map Blip, Fast Travel, and Dump House State Diagnostics.
- Custom VIper Launcher HTML settings UI (`viper_jasons_house_restored.ui.html`).
