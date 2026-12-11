# Plan: minimap-cyclopedia-editor

## Goal

Turn the Minimap screen into a single Cyclopedia map editor: markers drawn on the
map, full editing of the client's Cyclopedia map (markers, minimap colours,
areas/labels/NPCs) and replacing the whole map from an OTClient `.otmm`, writing
files the 15.30 client accepts.

## Verified facts this plan relies on

Research (data + Ghidra on `client1530.exe`), notes in the session scratchpad:

- `assets/map-<sha>.dat` is raw protobuf `tibia.protobuf.map.Map` (no unknown
  fields); re-encoding is byte-identical. Tiles are referenced **only** by its
  `resource_files`; the catalog only has the `map` and `fullmap` entries.
- Tile files: `<minimap|satellite>-<1/scale_factor>-<x/32:04>-<y/32:04>-<z:02>-<sha256(BMP)>.bmp.lzma`,
  `subarea-<area_id:04>-<sha256(BMP)>.bmp.lzma`. Grid origin (31872, 30976), floors 0-7.
  minimap 32/64, satellite 16/32/64, 207 subarea masks (z7, white = inside).
- CIP framing read by the client: any zero padding, `0x70`, method `0x0A` (LZMA),
  varint(unpacked BMP size), varint(13 + LZMA payload), LZMA-alone (props byte
  < 225; its 8-byte size field is ignored). BMP = V4 BITFIELDS 32 bpp bottom-up.
- The client does **not** validate hashes/sizes of asset files; names are opaque.
  One invalid catalog entry or a missing **subarea** file triggers the
  corrupted-asset / FORCE_PATCH flow; a missing minimap/satellite tile is just empty.
- Cyclopedia: one base layer at a time (map view = MINIMAP, surface view =
  SATELLITE, z > 7 = player's explored `minimap/Minimap_Color_*.png`). Markers =
  cells of `:/images/minimap/markers.png` in `bin/graphics_resources.rcc`.
- `.otmm` colour byte = same 6x6x6 palette index as the minimap tiles (99.99 %).

## Decisions (user)

- Single screen: map + markers overlay + synced marker list + layer panel;
  modes View / Markers / Paint / Replace.
- v1 edits everything: markers, minimap colour brush + region import
  (.otmm/PNG), replace from `.otmm`, areas/labels/NPCs editor.
- Satellite ("surface") is regenerated from the minimap colours on edit/replace.
- Replace wizard option for areas/subareas/NPCs: keep (default) or clear.

Defaults (not asked; change on request): keep the official grid/bounds and crop
the `.otmm`; floors 8-15 are view-only (explored layer); `backdrop_map` and
`assets.json` untouched; new files get new names (never overwrite in place);
every save backs up `catalog-content.json` + old `map.dat` with a manifest and
offers Restore; `.otmm` colour 0 / 255 = void; writes refuse while the client is
running. No new repo tests (user rule) — verification uses throwaway probes on
the real client files.

## Scope — affected files (exhaustive)

Backend (topological order):
- `src-tauri/Cargo.toml` — `sha2` as a direct dependency.
- `src-tauri/src/core/fs_util.rs` — `write_atomic_durable` / `sync_file` (flush before the rename) for the map write path.
- `src-tauri/src/core/lzma/mod.rs` — fix `decompress_cip` (parse both varints, like the client); add `compress_cip`.
- `src-tauri/src/features/minimap/parsers/cip_bmp.rs` (new) — BMP V4 32 bpp encode/decode.
- `src-tauri/src/features/minimap/parsers/mapdat.rs` (new) — load/save `map.dat`, tile naming, grid, 2x2 downscale, satellite from minimap colours.
- `src-tauri/src/features/minimap/parsers/otmm.rs` — iterate all fields with colours; end-marker check; colour 0 = void.
- `src-tauri/src/features/minimap/parsers/minimap.rs` — save markers.
- `src-tauri/src/features/minimap/parsers/mod.rs` — register modules.
- `src-tauri/src/features/minimap/commands/io.rs` — listing driven by `map.dat`; marker DTO keeps every field.
- `src-tauri/src/features/minimap/commands/markers.rs` (new) — save markers, marker icons from the RCC.
- `src-tauri/src/features/minimap/commands/cyclopedia.rs` (new) — load map.dat; Area/NPC DTOs (load output + edit input).
- `src-tauri/src/features/minimap/map_writer.rs` (new) — shared write path: open the client map, store tiles, commit map.dat + backup + catalog repoint, list/restore backups.
- `src-tauri/src/features/minimap/commands/edit.rs` (new) — `minimap_commit_edits` (fields / .otmm / PNG ops, derived tiles, areas/NPCs), progress events; `read_import_png` (shared PNG decode) + `minimap_read_image` (PNG import preview pixels).
- `src-tauri/src/features/minimap/commands/replace.rs` (new) — `minimap_replace_from_otmm`.
- `src-tauri/src/features/minimap/commands/backups.rs` (new) — `minimap_list_backups`, `minimap_restore_backup`.
- `src-tauri/src/features/minimap/commands/mod.rs` — register modules.
- `src-tauri/src/lib.rs` — `generate_handler!` entries.

Frontend:
- `src/commands.ts` — new `MINIMAP_*` names.
- `src/services/minimapService.ts` (new) — typed backend calls.
- `src/stores/minimapState.svelte.ts` (new) — floor, layers, view, pending edits, markers.
- `src/lib/components/MinimapBrowser.svelte` — becomes the shell (toolbar + 3 columns).
- `src/lib/components/minimap/MapViewport.svelte` (new) — pan/zoom + base layers.
- `src/lib/components/minimap/LayerPanel.svelte` (new)
- `src/lib/components/minimap/MarkerOverlay.svelte` (new)
- `src/lib/components/minimap/MarkerInspector.svelte` (new)
- `src/lib/components/minimap/MarkerIcon.svelte` (new) — icon cell / fallback dot shared by the panels.
- `src/lib/components/minimap/minimapMath.ts` (new) — pure world/screen, floor shift, scale pick, bucket hit-test, labels.
- `src/lib/components/minimap/zoneMasks.ts` (new) — lazy subarea mask decode, tint, hit-test.
- `src/lib/components/minimap/mapEdits.ts` (new) — pure: web-safe palette, brush / line / rect rasterisation on the grid, undo/redo history, commit ops (coalescing), touched tile slots.
- `src/lib/components/minimap/paintLayer.ts` (new) — pending edits drawn live (1 px/field chunk canvases in world space).
- `src/lib/components/minimap/PaintTools.svelte` (new)
- `src/lib/components/minimap/RegionImport.svelte` (new) — .otmm / PNG region import (inside PaintTools), PNG preview.
- `src/lib/components/minimap/ZoneTree.svelte` (new) — Areas list AREA → SUBAREA (search, focus, hover sync), shared by the Areas tab and AreaNpcEditor.
- `src/lib/components/minimap/InfoTip.svelte` (new) — "?" tooltip of the complex options (hover / focus, aria-describedby).
- `src/lib/components/minimap/AreaNpcEditor.svelte` (new)
- `src/lib/components/minimap/ReplaceFromOtmmDialog.svelte` (new)
- `src/lib/components/minimap/BackupsPanel.svelte` (new) — map backups list + Restore (inside LayerPanel).
- `src/utils/tibia8bit.ts` — palette reuse (`color8bitToRgb`, read-only: void never goes through it, so no change was needed).
- `src/i18n.ts` — every new `minimap.*` string in all 5 tables.

## Checklist

- [x] F1 Codec: `decompress_cip` fix, `compress_cip`, `cip_bmp`, `sha2`; probe: decode → encode → decode of all 1150 map tiles is pixel-identical.
- [x] F2 `map.dat` model + `minimap_load_mapdat`; probe: prost round-trip byte-identical.
- [x] F3 Gate: write a test change into the client (user chose the live install, with backup); the user confirmed it in the Cyclopedia.
- [x] F4 Single screen (read-only): map.dat-driven layers, explored layer for z > 7, markers overlay with real icons, synced list, hover inspector.
- [x] F5 Marker editing + `minimap_save_markers` (backup, client-running check).
- [x] F6 Commit pipeline: dirty tiles → BMP → CIP → names → minimap-64 + satellite regen → new map.dat → catalog → backup/manifest → restore. (Also the backend of F7-F9: region import, replace and areas/NPCs commands.)
- [x] F7 Paint tools + region import from `.otmm`/PNG.
- [x] F8 Replace-from-`.otmm` wizard (areas/NPCs keep or clear).
- [x] F9 Areas/labels/NPCs editor (map.dat only).
- [x] Validate: `cargo check` + `cargo test --lib` + `cargo fmt` + `npx tsc --noEmit` + `npm run build`
- [x] No stub / TODO left; checklist zeroed
- [x] F10 PNG import preview (backend decode + commit colour rule), Areas tab / list (was Zones), tooltips, dark select popups, 2 px/sqm only for Surface.

## Notes & decisions

- Builds on uncommitted work already in the tree (minimap fix + pan/zoom, NSIS
  bundle target); no stash/reset.
- Risk: the official launcher may re-download files that differ from
  `assets.json`; this install has no launcher. Backups + Restore mitigate it.
- Satellite regenerated from minimap colours looks flat by design (no sprite render).
- F3 gate (2026-10-12): a red 32x32-field square near the Thais temple (z7) was written
  into minimap 32/64 + satellite 16/32/64 tiles with `compress_cip`/`encode_bmp`, a new
  `map-<sha>.dat` and only the catalog's `map` line changed (backup
  `canary-studio-backups/cyclopedia-gate-1791833538`). The 15.30 client showed it in
  the Cyclopedia map and surface views — our writer output is accepted. For edits, the
  satellite is patched only at the edited fields (the rest of the art is kept).
- F4/F5: data on another floor is drawn shifted by (its z - viewed z) fields (client draws floor f at +f); labels/zones = floor 7 → (7 - z), hidden underground. Tiles are cropped (not stretched) to their map.dat extent. Auto scale re-renders 200 ms after zooming settles, keeping the old bitmap meanwhile. Map / surface on floors 0-7 stack floors 7..z deepest first, each shifted by (d - z), like the client (no levelSeparator darkening: its slider value is not known). "Open file" (any minimapmarkers.bin) and "Reload" are kept: another file is shown read-only (Markers mode locked, nothing to save); the screen edits only the client's own file.
- F6 (2026-10-12, scratch client only): a commit applies the edits to minimap-32 and recomputes minimap-64/satellite pixels only at the edited fields (untouched pixels byte-identical; a 64-scale pixel is the box2 of its 4 fields); missing tiles are created (satellite from the minimap colours); new names never overwrite. An edit beyond the declared fields of an official edge tile (320 fields of a 352 px bitmap) grows the declared extent to the bitmap. PNG import: alpha < 128 = void, else the nearest web-safe colour; region imports replace the whole rectangle (void included). Areas: removed ids are dropped from their parents' subarea_ids and masks of ids that are no longer SUBAREA are dropped; NPC subarea ids are validated, not rewritten. Restore repoints only the catalog's `map` entry (other tools also edit the catalog), so the catalog is byte-identical to the backup's when nothing else changed. Replace from the IglaOTS worldmap.otmm: ~22 s fresh, ~2 s when every tile already exists.
- F7-F9 (2026-10-12, scratch client + mocked-Tauri UI harness only): modes View / Markers / Paint / Areas & NPCs / Replace. Map edits (strokes, rectangle fills, region imports, area and NPC changes) are staged in the store and written by one "Save map" (`minimap_commit_edits`); markers keep their own Save. Strokes are square brushes stamped along Bresenham lines, clipped to the official grid; runs of strokes between imports become one `fields` op per floor with the last write per field, imports keep their place. Undo/redo per stroke / import (Ctrl+Z, Ctrl+Y / Ctrl+Shift+Z). Left button = tool in Paint / Areas, middle button or Space+drag pans. Staged edits are drawn between the floors like the client stacks them (see the review fixes below). The PNG import had no pixel preview at first (superseded by F10). A rectangle fill is capped at 512x512 fields (bigger regions go through an import). Deleting an AREA also deletes the subareas only it lists; NPCs of deleted subareas lose their subarea (the backend would refuse unknown ids). New NPCs take the subarea whose zone mask covers the clicked field. The save confirmation lists the tile files the commit may rewrite (same slot math as the backend: 10 predicted = 10 written in the probe).
- F6 review fixes: reads and writes use the fixed official grid (31872,30976 + 2400x2048), not one derived from the listed tiles (a sparse map after a replace used to shrink it). Map writes (commit / replace / restore) hold a process-wide lock (a second one is refused while one runs); the commit point re-reads the catalog, refuses with `stale:` if its map moved on, re-checks that the client is not running, and backs up and repoints the fresh catalog text (other tools' catalog edits are kept). Tiles, map.dat, backup files and the catalog are flushed to disk before their rename. Names from map.dat must be bare file names before they are read or backed up. A backup folder is removed again when the repoint fails. `.otmm` blocks are inflated to at most 64*64*3 bytes.
- F7-F9 review fixes: the stacked Map / Surface view is split into one base canvas per run of floors, cut at each floor with staged edits, and each floor's edits are stacked right above its own tiles (z-index), so edits on a deeper floor no longer cover the upper floors. Void on the ground floor is drawn in the clear colour; on floors 0-6 it is transparent and punches that floor's own tile pixels (kept pristine offscreen, recomposed when the masks change), so the deeper floors show through like in the client. All canvases of one render share a 64 Mpx budget. Region imports are blitted per chunk (whole-grid import ~0.2 s instead of ~1.8 s, also on undo / redo). A map write (commit / replace / restore) stays busy until the new map is loaded, the mode panel is inert meanwhile, and map clicks in Paint / Areas are ignored. The .otmm picker of the left panel is disabled while the Replace wizard or an import source owns the .otmm layer (the base-layer radios too during an import source); going back to an import's source shows its own file again. Ctrl+Z / Ctrl+Y / Escape are ignored while a confirmation is open; Space pans only with the pointer over the map. Errors in the status line wrap instead of being cut.
- F10 (2026-10-12): PNG import preview: `minimap_read_image` returns the pixels of `read_import_png` (the decoder the commit uses: .png + signature, <= 64 MB, <= grid size), the frontend applies the commit rule (alpha < 128 = void, channels to the nearest multiple of 51) — not a browser decode, whose premultiplied canvas moves 25 -> 26 / 77 -> 76 at alpha 129-130 (measured), across a web-safe boundary. Probe: the real commit of 4 test PNGs (8/16-bit RGBA, palette + tRNS, grey + alpha) wrote fields byte-identical to the preview; whole-grid PNG quantised in ~16 ms. Staged imports always carry pixels now (eyedropper reads them; the 'unknown colour' path and its keys are gone). Zones: Zones tab beside the mode panel (outside Areas & NPCs, where the editor's areas tab is the same ZoneTree); picking frames the zone's mask extent (<= 4 px/sqm) or centres its label, switching to floor 7 underground; the pick is highlighted on the map in every mode (masks + dashed extent), the zone under the pointer highlights its row; Escape / a View click clears it. Selects: --bg-primary / --bg-secondary are not defined anywhere, so the minimap selects were transparent and Chromium drew their option list white with the theme's white text; one rule on .minimap-browser select / option (color-scheme dark + theme colours) fixes every select of the screen (other app selects have opaque backgrounds). The same undefined tokens are still used by other minimap panel backgrounds (and other screens): left as is. 2 px/sqm: offered only where tiles exist (Surface = satellite-16); Map has no 16-scale tiles.
- Areas = zones (2026-10-12, user: "areas e zones são as mesma coisas"): the client's zones are the Cyclopedia areas / subareas (the subarea masks), so the UI has one concept, Areas. Overlays: one Areas group with Names (labels, default on) and Fill (subarea masks tinted per area, default off). The right panel's Zones tab is the Areas tab (same ZoneTree; still hidden in Areas & NPCs, whose own Areas tab is the only list there). Every zone / zona / зона text now says area / subarea / subarea mask (keys renamed: minimap.overlay.labels/zones -> minimap.overlay.areaNames/areaFill, minimap.zones.hint/noPosition -> minimap.areas.pickHint/noPosition, + minimap.areas.title). Code identifiers (ZoneTree, zoneMasks, hoverZoneId, OverlayToggles.labels/zones) kept; RightTab 'zones' -> 'areas'. launcher.map.desc ("zones and biomes", the future procedural map editor) is a different feature: left as is.
