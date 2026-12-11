<script lang="ts">
    // Cyclopedia map screen: toolbar + layer panel | map viewport | the mode's
    // panel (marker inspector, paint tools, areas / NPCs editor, replace
    // wizard) with an Areas tab (the areas list; inside Areas & NPCs it is the
    // editor's own areas tab).
    import { open } from "@tauri-apps/plugin-dialog";
    import { onMount } from "svelte";
    import AreaNpcEditor from "./minimap/AreaNpcEditor.svelte";
    import InfoTip from "./minimap/InfoTip.svelte";
    import LayerPanel from "./minimap/LayerPanel.svelte";
    import MapViewport from "./minimap/MapViewport.svelte";
    import MarkerInspector from "./minimap/MarkerInspector.svelte";
    import PaintTools from "./minimap/PaintTools.svelte";
    import ReplaceFromOtmmDialog from "./minimap/ReplaceFromOtmmDialog.svelte";
    import ZoneTree from "./minimap/ZoneTree.svelte";
    import { editCounts, touchedSlots } from "./minimap/mapEdits";
    import { MAX_FLOOR, MIN_FLOOR, pxPerField } from "./minimap/minimapMath";
    import { minimap, progressText, ZOOM_STEP, type EditorMode, type ScaleChoice } from "../../stores/minimapState.svelte";
    import { assetsState } from "../../stores/assetsState.svelte";
    import { confirmState } from "../../stores/confirmState.svelte";
    import {
        clientFile,
        clientMinimapFile,
        confirmLines,
        decodeImage,
        errorMessage,
        fileName,
        isTextInput,
        listExplored,
        loadMarkerIcons,
        MAP_BACKUP_DIR,
        parentDir,
        resolveClientPath,
    } from "../../services/minimapService";
    import { translate, type TranslationKey } from "../../i18n";

    const floors = Array.from({ length: MAX_FLOOR - MIN_FLOOR + 1 }, (_, i) => MIN_FLOOR + i);
    /** Modes; `map` = needs the client's map.dat. */
    const modes: { id: EditorMode; key: TranslationKey; map: boolean }[] = [
        { id: "view", key: "minimap.mode.view", map: false },
        { id: "markers", key: "minimap.mode.markers", map: false },
        { id: "paint", key: "minimap.mode.paint", map: true },
        { id: "areas", key: "minimap.mode.areas", map: true },
        { id: "replace", key: "minimap.mode.replace", map: true },
    ];
    /** Replaced tile names listed in the save confirmation before "+N more". */
    const LISTED_FILES = 8;
    /** Right panel tab of the mode's own panel (Areas & NPCs has its own tabs). */
    const MODE_TAB_KEYS: Record<Exclude<EditorMode, "areas">, TranslationKey> = {
        view: "minimap.overlay.markers",
        markers: "minimap.overlay.markers",
        paint: "minimap.mode.paint",
        replace: "minimap.mode.replace",
    };

    let saving = $state(false);
    let pending = $derived(minimap.pendingCount);
    let mapPending = $derived(minimap.mapPendingCount);
    let busy = $derived(minimap.busy !== "");
    const setStatus = (text: string, isError = false) => minimap.setStatus(text, isError);

    // ---- loading ------------------------------------------------------------------
    async function loadIcons(path: string) {
        if (minimap.iconsUrl) URL.revokeObjectURL(minimap.iconsUrl);
        minimap.iconsUrl = null;
        minimap.iconsImg = null;
        try {
            const bytes = await loadMarkerIcons(path);
            const img = await decodeImage(bytes, "image/png");
            minimap.iconsImg = img;
            // Kept alive for the CSS sprites (list, filter, type picker).
            minimap.iconsUrl = URL.createObjectURL(new Blob([bytes], { type: "image/png" }));
        } catch (e) {
            console.warn("marker icons unavailable, drawing dots:", e);
        }
    }

    /** Same files in the same order: keep the old array so the viewport does not re-decode. */
    function samePaths(a: readonly { path: string }[], b: readonly { path: string }[]): boolean {
        return a.length === b.length && a.every((x, i) => x.path === b[i].path);
    }

    async function init() {
        const path = await resolveClientPath();
        if (path !== minimap.tibiaPath) {
            minimap.tibiaPath = path;
            minimap.needsFit = true;
        }
        minimap.dataLoaded = false;
        minimap.markersFile = null; // the screen opens on the client's own markers
        void loadIcons(path);
        const [mapError, explored, markerError] = await Promise.all([
            minimap.loadMapData(),
            listExplored(path).catch((e: unknown) => {
                console.warn("explored minimap unavailable:", e);
                return [];
            }),
            minimap.loadMarkers(),
        ]);
        if (!samePaths(minimap.explored, explored)) minimap.explored = explored;
        minimap.dataLoaded = true;
        reportMarkers(markerError ?? mapError);
    }

    /** Status after (re)loading markers: the error verbatim, else the count. */
    function reportMarkers(error: string | null) {
        if (error) setStatus(error, true);
        else setStatus(translate("minimap.status.markers", { count: minimap.markers.length }));
    }

    onMount(() => {
        void init();
    });

    // ---- markers: save / discard -----------------------------------------------------
    async function save() {
        if (pending === 0 || saving || minimap.readOnlyMarkers) return;
        const path = minimap.tibiaPath;
        const lines = [
            translate("minimap.save.file", {
                count: minimap.markers.length,
                path: clientMinimapFile(path, "minimapmarkers.bin"),
            }),
            translate("minimap.save.backup", { path: clientMinimapFile(path, "minimapmarkers.original.bin") }),
            translate("minimap.save.clientClosed"),
        ];
        if (!(await confirmLines(lines, translate("minimap.save.title"), translate("minimap.btn.save")))) return;
        saving = true;
        try {
            const r = await minimap.saveMarkers();
            setStatus(
                r.backup_path
                    ? translate("minimap.save.doneBackup", { path: r.path, backup: r.backup_path })
                    : translate("minimap.save.done", { path: r.path }),
            );
        } catch (e) {
            setStatus(errorMessage(e), true); // verbatim (e.g. the client is running)
        } finally {
            saving = false;
        }
    }

    async function discard() {
        reportMarkers(await minimap.loadMarkers());
    }

    /** True when no marker change is staged or the user agrees to drop them. */
    async function confirmDropPending(messageKey: TranslationKey, confirmKey: TranslationKey): Promise<boolean> {
        if (pending === 0) return true;
        return confirmLines([translate(messageKey, { count: pending })], translate("minimap.leave.title"), translate(confirmKey));
    }

    async function reload() {
        if (await confirmDropPending("minimap.discard.message", "minimap.btn.discard")) await discard();
    }

    /** View another minimapmarkers.bin (a backup, another profile) read-only. */
    async function openMarkersFile() {
        const picked = await open({
            title: translate("minimap.dialog.openMarkers"),
            filters: [{ name: "Minimap markers", extensions: ["bin"] }],
        });
        if (typeof picked !== "string") return;
        if (!(await confirmDropPending("minimap.discard.message", "minimap.btn.discard"))) return;
        reportMarkers(await minimap.openMarkersFile(picked));
    }

    async function closeMarkersFile() {
        reportMarkers(await minimap.openMarkersFile(null));
    }

    // ---- map edits: save / discard ------------------------------------------------------
    const slotKey = (kind: string, scale: number, x: number, y: number, z: number) => `${kind}:${scale}:${x}:${y}:${z}`;

    /** Confirmation lines of a map save: what is staged, the tiles rewritten, map.dat, catalog, backup. */
    function mapSaveLines(): string[] | null {
        const md = minimap.mapdat;
        const request = minimap.buildCommitRequest();
        if (!md || !request) return null;
        const counts = editCounts(minimap.history.done);
        const lines = [
            translate("minimap.mapSave.edits", { strokes: counts.strokes, imports: counts.imports, areas: minimap.areaChanges, npcs: minimap.npcChanges }),
        ];
        const slots = touchedSlots(request.ops, md.grid);
        if (slots.length > 0) {
            const existing = new Map(minimap.tiles.map((t) => [slotKey(t.kind, t.scale, t.x, t.y, t.z), t.file_name]));
            const replaced = slots.flatMap((s) => existing.get(slotKey(s.kind, s.scale, s.x, s.y, s.z)) ?? []);
            const tileFloors = [...new Set(slots.map((s) => s.z))].sort((a, b) => a - b).join(", ");
            lines.push(translate("minimap.mapSave.tiles", { count: slots.length, replaced: replaced.length, created: slots.length - replaced.length, floors: tileFloors }));
            if (replaced.length > 0) {
                const more = replaced.length > LISTED_FILES ? translate("minimap.mapSave.more", { count: replaced.length - LISTED_FILES }) : "";
                lines.push(translate("minimap.mapSave.replaces", { files: replaced.slice(0, LISTED_FILES).join(", ") + more }));
            }
        }
        lines.push(
            translate("minimap.mapSave.mapdat", { path: parentDir(md.map_path), map: md.map_file }),
            translate("minimap.mapSave.backup", { path: clientFile(minimap.tibiaPath, MAP_BACKUP_DIR, "edit-…"), map: md.map_file }),
            translate("minimap.save.clientClosed"),
        );
        return lines;
    }

    async function saveMap() {
        if (mapPending === 0 || busy) return;
        const lines = mapSaveLines();
        if (!lines || !(await confirmLines(lines, translate("minimap.mapSave.title"), translate("minimap.btn.saveMap")))) return;
        try {
            const r = await minimap.commitMap();
            setStatus(translate("minimap.mapSave.done", { map: r.new_map_file, backup: r.backup_dir }));
        } catch (e) {
            setStatus(errorMessage(e), true); // verbatim (stale map, client running, …)
        }
    }

    async function discardMap() {
        if (mapPending === 0 || busy) return;
        const ok = await confirmLines([translate("minimap.mapDiscard.message", { count: mapPending })], translate("minimap.leave.title"), translate("minimap.btn.discard"));
        if (!ok) return;
        const error = await minimap.discardMapEdits();
        setStatus(error ?? translate("minimap.mapDiscard.done"), error !== null);
    }

    // ---- modes & leaving ---------------------------------------------------------------
    async function switchMode(next: EditorMode) {
        if (next === minimap.mode || busy) return;
        if (minimap.mode === "paint" && minimap.importDraft) {
            const ok = await confirmLines([translate("minimap.import.dropGuard")], translate("minimap.leave.title"), translate("minimap.btn.discard"));
            if (!ok) return;
        }
        if (next === "replace" && mapPending > 0) {
            const ok = await confirmLines([translate("minimap.replace.pendingGuard", { count: mapPending })], translate("minimap.leave.title"), translate("minimap.btn.continue"));
            if (!ok) return;
        }
        minimap.setMode(next);
    }

    async function goBack() {
        if (busy) return;
        const total = pending + mapPending;
        if (total > 0) {
            const ok = await confirmLines([translate("minimap.leave.message", { markers: pending, map: mapPending })], translate("minimap.leave.title"), translate("minimap.leave.confirm"));
            if (!ok) return;
        }
        if (pending > 0) await minimap.loadMarkers(); // drop the staged marker edits
        if (mapPending > 0) await minimap.discardMapEdits();
        minimap.setMode("view");
        assetsState.viewMode = "categories";
    }

    /**
     * Ctrl+Z / Ctrl+Y (Ctrl+Shift+Z) undo / redo paint; Escape drops the import
     * being placed and, outside Areas & NPCs, the area highlight (not under a
     * confirmation).
     */
    function onKeyDown(e: KeyboardEvent) {
        if (isTextInput(e.target) || busy || confirmState.options) return;
        if (e.key === "Escape") {
            minimap.cancelImport();
            minimap.addingNpc = false;
            if (minimap.mode !== "areas") minimap.selectedAreaId = null;
            return;
        }
        if (minimap.mode !== "paint" || !(e.ctrlKey || e.metaKey)) return;
        const key = e.key.toLowerCase();
        if (key === "z" && !e.shiftKey) {
            e.preventDefault();
            minimap.undo();
        } else if (key === "y" || (key === "z" && e.shiftKey)) {
            e.preventDefault();
            minimap.redo();
        }
    }

    // ---- toolbar helpers ------------------------------------------------------------
    const fmtPx = (scale: number) => String(pxPerField(scale));

    let scaleValue = $derived(typeof minimap.scale === "number" && minimap.layerScales.includes(minimap.scale) ? String(minimap.scale) : "auto");

    function onScaleChange(value: string) {
        const choice: ScaleChoice = value === "auto" ? "auto" : Number.parseInt(value, 10);
        minimap.scale = choice;
    }

    let markersFileTitle = $derived(minimap.markersFile ? translate("minimap.markers.readOnly", { path: minimap.markersFile }) : "");

    let zoomLabel = $derived(`${minimap.zoom >= 0.1 ? Math.round(minimap.zoom * 100) : (minimap.zoom * 100).toFixed(1)}%`);

    function modeLockTitle(id: EditorMode, needsMap: boolean): string | undefined {
        if (id === "markers" && minimap.readOnlyMarkers) return markersFileTitle;
        if (needsMap && !minimap.mapdat) return translate("minimap.mode.needsMap");
        return undefined;
    }

    let showMapGroup = $derived(minimap.mode === "paint" || minimap.mode === "areas" || mapPending > 0);
    /** Areas & NPCs shows the areas list in its own tabs (no second Areas tab). */
    let modeTabKey = $derived(minimap.mode === "areas" ? null : MODE_TAB_KEYS[minimap.mode]);
    let areasTab = $derived(modeTabKey !== null && minimap.rightTab === "areas");
    let statusText = $derived(busy ? progressText(minimap.progress) : minimap.status);
</script>

<svelte:window onkeydown={onKeyDown} />

<div class="minimap-browser">
    <header class="mm-toolbar">
        <button class="mm-btn" onclick={goBack} disabled={busy}>← {translate("rcc.back")}</button>

        <div class="mm-seg" role="group" aria-label={translate("minimap.mode.title")}>
            {#each modes as m (m.id)}
                {@const lockTitle = modeLockTitle(m.id, m.map)}
                <button
                    class="mm-btn"
                    class:active={minimap.mode === m.id}
                    disabled={lockTitle !== undefined || busy}
                    title={lockTitle}
                    onclick={() => switchMode(m.id)}>{translate(m.key)}</button
                >
            {/each}
        </div>

        <div class="mm-group">
            <button class="mm-btn" onclick={openMarkersFile} disabled={saving}>{translate("minimap.btn.openFile")}</button>
            <button class="mm-btn" onclick={reload} disabled={saving}>{translate("minimap.btn.reload")}</button>
            {#if minimap.markersFile}
                <span class="mm-file" title={markersFileTitle}>{fileName(minimap.markersFile)}</span>
                <button class="mm-btn" onclick={closeMarkersFile}>{translate("minimap.btn.clientFile")}</button>
            {/if}
        </div>

        <div class="mm-group">
            <button
                class="mm-btn mm-icon"
                onclick={() => minimap.setFloor(minimap.floor - 1)}
                disabled={minimap.floor <= MIN_FLOOR}
                title={translate("minimap.floor.up")}
                aria-label={translate("minimap.floor.up")}>▲</button
            >
            <select
                class="mm-select"
                value={minimap.floor}
                onchange={(e) => minimap.setFloor(Number.parseInt(e.currentTarget.value, 10))}
                aria-label={translate("minimap.floor")}
            >
                {#each floors as f (f)}
                    <option value={f}>{translate("minimap.floor")} {f}</option>
                {/each}
            </select>
            <button
                class="mm-btn mm-icon"
                onclick={() => minimap.setFloor(minimap.floor + 1)}
                disabled={minimap.floor >= MAX_FLOOR}
                title={translate("minimap.floor.down")}
                aria-label={translate("minimap.floor.down")}>▼</button
            >
        </div>

        <div class="mm-group">
            <select
                class="mm-select"
                value={scaleValue}
                onchange={(e) => onScaleChange(e.currentTarget.value)}
                disabled={minimap.layerScales.length === 0}
                aria-label={translate("minimap.scale")}
                aria-describedby="mm-tip-scale"
            >
                <option value="auto">
                    {minimap.activeScale === null
                        ? translate("minimap.scale.autoOnly")
                        : translate("minimap.scale.auto", { px: fmtPx(minimap.activeScale) })}
                </option>
                {#each minimap.layerScales as s (s)}
                    <option value={String(s)}>{translate("minimap.scale.option", { px: fmtPx(s) })}</option>
                {/each}
            </select>
            <InfoTip id="mm-tip-scale" topic={translate("minimap.scale")} text={translate("minimap.tip.scale")} />
        </div>

        <div class="mm-group">
            <button
                class="mm-btn mm-icon"
                onclick={() => minimap.zoomBy(1 / ZOOM_STEP)}
                title={translate("minimap.zoom.out")}
                aria-label={translate("minimap.zoom.out")}>−</button
            >
            <span class="mm-zoom-level" title={translate("minimap.zoom.level")}>{zoomLabel}</span>
            <button
                class="mm-btn mm-icon"
                onclick={() => minimap.zoomBy(ZOOM_STEP)}
                title={translate("minimap.zoom.in")}
                aria-label={translate("minimap.zoom.in")}>+</button
            >
            <button class="mm-btn" onclick={() => minimap.fitView()} disabled={!minimap.fitExtent} title={translate("minimap.zoom.fitTitle")}
                >{translate("minimap.zoom.fit")}</button
            >
            <InfoTip topic={translate("minimap.zoom.level")} text={translate("minimap.tip.zoom")} />
        </div>

        {#if minimap.mode === "markers" || pending > 0}
            <div class="mm-group mm-pending">
                <span class="mm-pending-count" class:dirty={pending > 0}>{translate("minimap.pending.markers", { count: pending })}</span>
                <button class="mm-btn primary" onclick={save} disabled={pending === 0 || saving}>{translate("minimap.btn.save")}</button>
                <button class="mm-btn" onclick={discard} disabled={pending === 0 || saving}>{translate("minimap.btn.discard")}</button>
            </div>
        {/if}

        {#if showMapGroup}
            <div class="mm-group mm-pending">
                <span class="mm-pending-count" class:dirty={mapPending > 0}>{translate("minimap.pending.map", { count: mapPending })}</span>
                <button class="mm-btn primary" onclick={saveMap} disabled={mapPending === 0 || busy} aria-describedby="mm-tip-save-map">{translate("minimap.btn.saveMap")}</button>
                <button class="mm-btn" onclick={discardMap} disabled={mapPending === 0 || busy}>{translate("minimap.btn.discard")}</button>
                <InfoTip id="mm-tip-save-map" topic={translate("minimap.btn.saveMap")} text={translate("minimap.tip.saveMap")} />
            </div>
        {/if}

        <div class="mm-group mm-panels">
            <button
                class="mm-btn mm-icon"
                class:active={minimap.leftOpen}
                onclick={() => (minimap.leftOpen = !minimap.leftOpen)}
                title={translate("minimap.panel.layers")}
                aria-label={translate("minimap.panel.layers")}
                aria-pressed={minimap.leftOpen}>☰</button
            >
            <button
                class="mm-btn mm-icon"
                class:active={minimap.rightOpen}
                onclick={() => (minimap.rightOpen = !minimap.rightOpen)}
                title={translate("minimap.panel.markers")}
                aria-label={translate("minimap.panel.markers")}
                aria-pressed={minimap.rightOpen}>📍</button
            >
        </div>

        {#if statusText}
            <span class="mm-status" class:error={!busy && minimap.statusIsError} class:busy title={statusText}>{statusText}</span>
        {/if}
    </header>

    <div class="mm-body">
        {#if minimap.leftOpen}
            <div class="mm-side left"><LayerPanel /></div>
        {/if}
        <MapViewport />
        {#if minimap.rightOpen}
            <!-- Inert during a map write: the reload afterwards drops anything staged meanwhile. -->
            <div class="mm-side right" inert={busy}>
                {#if modeTabKey !== null}
                    <div class="mm-rtabs" role="tablist">
                        <button
                            class="mm-rtab"
                            class:active={!areasTab}
                            role="tab"
                            id="mm-rtab-mode"
                            aria-selected={!areasTab}
                            aria-controls="mm-rpanel-mode"
                            onclick={() => (minimap.rightTab = "mode")}>{translate(modeTabKey)}</button
                        >
                        <button
                            class="mm-rtab"
                            class:active={areasTab}
                            role="tab"
                            id="mm-rtab-areas"
                            aria-selected={areasTab}
                            aria-controls="mm-rpanel-areas"
                            onclick={() => (minimap.rightTab = "areas")}>{translate("minimap.areas.title")}</button
                        >
                    </div>
                {/if}
                <!-- The mode's panel stays mounted under the Areas tab (an import being set up keeps its state). -->
                <div
                    class="mm-rpanel"
                    id="mm-rpanel-mode"
                    role={modeTabKey === null ? undefined : "tabpanel"}
                    aria-labelledby={modeTabKey === null ? undefined : "mm-rtab-mode"}
                    hidden={areasTab}
                >
                    {#if minimap.mode === "paint"}
                        <PaintTools />
                    {:else if minimap.mode === "areas"}
                        <AreaNpcEditor />
                    {:else if minimap.mode === "replace"}
                        <ReplaceFromOtmmDialog />
                    {:else}
                        <MarkerInspector />
                    {/if}
                </div>
                {#if areasTab}
                    <div class="mm-rpanel" id="mm-rpanel-areas" role="tabpanel" aria-labelledby="mm-rtab-areas">
                        <aside class="mm-mode-panel">
                            <header class="mm-panel-head">
                                <h3>{translate("minimap.areas.tab", { count: minimap.areas.length })}</h3>
                                <p class="mm-hint">{translate("minimap.areas.pickHint")}</p>
                            </header>
                            <ZoneTree />
                        </aside>
                    </div>
                {/if}
            </div>
        {/if}
    </div>
</div>

<style>
    .minimap-browser {
        display: flex;
        flex-direction: column;
        /* Definite height: the map view's content is absolutely positioned,
           so it can only get its height from flex: 1 here. */
        height: 100vh;
        overflow: hidden;
        background: var(--bg-primary);
        color: var(--text-primary);
    }
    .mm-toolbar {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 0.5rem 0.75rem;
        padding: 0.6rem 1rem;
        border-bottom: 1px solid var(--border-color);
    }
    .mm-group,
    .mm-seg {
        display: flex;
        align-items: center;
        gap: 0.25rem;
    }
    .mm-btn,
    .mm-select {
        background: var(--gradient-card);
        border: 1px solid var(--border-color);
        color: var(--text-primary);
        border-radius: var(--radius-md);
        padding: 0.4rem 0.7rem;
        cursor: pointer;
        font-size: 0.85rem;
    }
    .mm-icon {
        padding: 0.4rem 0.55rem;
        line-height: 1;
    }
    .mm-btn.active,
    .mm-btn.primary:not(:disabled) {
        border-color: var(--primary-accent);
        background: var(--primary-accent);
        color: #fff;
    }
    .mm-btn:disabled,
    .mm-select:disabled {
        opacity: 0.5;
        cursor: default;
    }
    .mm-zoom-level {
        min-width: 3.5rem;
        text-align: center;
        font-size: 0.8rem;
        color: var(--text-muted);
        font-variant-numeric: tabular-nums;
    }
    .mm-file {
        max-width: 14rem;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font-size: 0.8rem;
        color: #f0b429;
    }
    .mm-pending-count {
        font-size: 0.8rem;
        color: var(--text-muted);
    }
    .mm-pending-count.dirty {
        color: #f0b429;
        font-weight: 600;
    }
    .mm-panels {
        margin-left: auto;
    }
    .mm-status {
        flex: 1 1 100%;
        font-size: 0.8rem;
        color: var(--text-muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .mm-status.error {
        color: #e74c3c;
        white-space: normal; /* backend errors are shown verbatim, in full */
    }
    .mm-status.busy {
        color: #f0b429;
    }
    .mm-body {
        position: relative;
        flex: 1;
        min-height: 0;
        display: flex;
    }
    .mm-side {
        display: flex;
        min-height: 0;
    }
    .mm-side[inert] {
        opacity: 0.7;
    }
    /* Every select of the screen, opened list included: Chromium / WebView2
       draws the native option list from the select's and the options' colours
       (an undefined background left it white with the theme's white text). */
    .minimap-browser :global(select) {
        color-scheme: dark;
        background-color: var(--tertiary-bg);
        color: var(--text-primary);
    }
    .minimap-browser :global(select option) {
        background-color: var(--secondary-bg);
        color: var(--text-primary);
    }
    .minimap-browser :global(select option:checked) {
        background-color: var(--primary-accent);
        color: #fff;
    }
    /* Right column: the tab strip, then the mode's panel / the areas list. */
    .mm-side.right {
        width: 290px;
        flex-shrink: 0;
        flex-direction: column;
        border-left: 1px solid var(--border-color);
        background: var(--bg-secondary);
        font-size: 0.85rem;
    }
    .mm-rtabs {
        display: flex;
        border-bottom: 1px solid var(--border-color);
    }
    .mm-rtab {
        flex: 1;
        background: none;
        border: none;
        border-bottom: 2px solid transparent;
        color: var(--text-secondary);
        padding: 0.45rem 0.3rem;
        cursor: pointer;
        font-size: 0.8rem;
    }
    .mm-rtab.active {
        color: var(--text-primary);
        border-bottom-color: var(--primary-accent);
    }
    .mm-rpanel {
        flex: 1;
        min-height: 0;
        display: flex;
        flex-direction: column;
    }
    .mm-rpanel[hidden] {
        display: none;
    }
    .mm-rpanel > :global(*) {
        flex: 1;
        min-height: 0;
    }
    /* The mode panels on the right (paint tools, areas / NPCs, replace wizard, areas list). */
    .mm-side.right :global(.mm-mode-panel) {
        display: flex;
        flex-direction: column;
        min-height: 0;
    }
    .mm-side.right :global(.mm-mode-panel .mm-panel-head) {
        padding: 0.6rem 0.75rem;
        border-bottom: 1px solid var(--border-color);
        display: flex;
        flex-direction: column;
        gap: 0.35rem;
    }
    .mm-side.right :global(.mm-mode-panel .mm-panel-head h3) {
        margin: 0;
        font-size: 0.75rem;
        text-transform: uppercase;
        letter-spacing: 0.04em;
        color: var(--text-secondary);
    }
    .mm-side.right :global(.mm-mode-panel .mm-panel-head .mm-hint) {
        margin: 0;
        font-size: 0.75rem;
        color: var(--text-muted);
    }
    .mm-side.right :global(.mm-mode-panel .mm-panel-body) {
        flex: 1;
        min-height: 0;
        overflow-y: auto;
        padding: 0.6rem 0.75rem;
        display: flex;
        flex-direction: column;
        gap: 0.85rem;
    }
    /* Narrow windows: the panels float over the map instead of squeezing it. */
    @media (max-width: 900px) {
        .mm-side {
            position: absolute;
            top: 0;
            bottom: 0;
            z-index: 3;
            box-shadow: 0 0 12px rgba(0, 0, 0, 0.5);
        }
        .mm-side.left {
            left: 0;
        }
        .mm-side.right {
            right: 0;
        }
    }
</style>
