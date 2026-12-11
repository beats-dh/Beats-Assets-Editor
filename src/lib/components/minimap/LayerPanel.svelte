<script lang="ts">
    // Left panel: one base layer at a time + overlay toggles (markers, the
    // Areas group: names / fill, NPCs; marker type filter like the
    // Cyclopedia's marker checkboxes) and the map backups.
    import { open } from "@tauri-apps/plugin-dialog";
    import BackupsPanel from "./BackupsPanel.svelte";
    import InfoTip from "./InfoTip.svelte";
    import MarkerIcon from "./MarkerIcon.svelte";
    import { isAboveGround, MARKER_TYPE_COUNT, type BaseLayer } from "./minimapMath";
    import { minimap, type OverlayToggles } from "../../../stores/minimapState.svelte";
    import { errorMessage, fileName, otmmInfo } from "../../../services/minimapService";
    import { translate } from "../../../i18n";

    let aboveGround = $derived(isAboveGround(minimap.floor));
    let otmmLoading = $state(false);
    /** The replace wizard / an import source owns the .otmm on screen: it is what they write or cut. */
    let otmmLocked = $derived(minimap.mode === "replace" || minimap.importDraft?.stage === "source");
    /** The rectangle of an import source is picked on its .otmm preview: the base layer stays. */
    let baseLocked = $derived(minimap.importDraft?.stage === "source");

    const bases: { id: BaseLayer; label: () => string; surfaceOnly: boolean }[] = [
        { id: "map", label: () => translate("minimap.layer.map"), surfaceOnly: true },
        { id: "surface", label: () => translate("minimap.layer.surface"), surfaceOnly: true },
        { id: "explored", label: () => translate("minimap.layer.explored"), surfaceOnly: false },
        { id: "otmm", label: () => translate("minimap.layer.otmm"), surfaceOnly: false },
    ];

    type OverlayRow = { id: keyof OverlayToggles; label: () => string };
    /** The Areas group (floor-7 data, floors 0-7 only): their names and the subarea masks' fill. */
    const areaRows: OverlayRow[] = [
        { id: "labels", label: () => translate("minimap.overlay.areaNames") },
        { id: "zones", label: () => translate("minimap.overlay.areaFill") },
    ];
    const markersRow: OverlayRow = { id: "markers", label: () => translate("minimap.overlay.markers") };
    const npcsRow: OverlayRow = { id: "npcs", label: () => translate("minimap.overlay.npcs") };

    function setAllTypes(on: boolean) {
        minimap.markerTypes = Array.from({ length: MARKER_TYPE_COUNT }, () => on);
    }

    function toggleType(i: number) {
        const next = minimap.markerTypes.slice();
        next[i] = !next[i];
        minimap.markerTypes = next;
    }

    async function openOtmm() {
        if (otmmLocked) return;
        const picked = await open({
            title: translate("minimap.dialog.openOtmm"),
            filters: [{ name: "OTClient minimap", extensions: ["otmm"] }],
        });
        if (typeof picked !== "string" || otmmLocked) return;
        otmmLoading = true;
        try {
            const floors = await otmmInfo(picked);
            minimap.otmmFloors = floors;
            minimap.otmmPath = picked;
            minimap.base = "otmm";
            minimap.needsFit = true; // a different file: frame it on first render
            if (floors.length > 0 && !floors.some((f) => f.floor === minimap.floor)) {
                // Stay on the current floor when it has data; else the most detailed one.
                minimap.setFloor(floors.reduce((a, b) => (b.blocks > a.blocks ? b : a)).floor);
            }
        } catch (e) {
            minimap.setStatus(errorMessage(e), true);
        } finally {
            otmmLoading = false;
        }
    }

    let otmmName = $derived(minimap.otmmPath ? fileName(minimap.otmmPath) : "");
</script>

<aside class="mm-panel">
    <section>
        <h3>
            {translate("minimap.layer.title")}
            <InfoTip id="mm-tip-layers" topic={translate("minimap.layer.title")} text={translate("minimap.tip.layers")} />
        </h3>
        {#each bases as b (b.id)}
            <label class="mm-row" class:disabled={b.surfaceOnly && !aboveGround}>
                <input type="radio" name="mm-base" value={b.id} bind:group={minimap.base} disabled={baseLocked} aria-describedby="mm-tip-layers" />
                <span>{b.label()}</span>
            </label>
        {/each}
        {#if !aboveGround && (minimap.base === "map" || minimap.base === "surface")}
            <p class="mm-hint">{translate("minimap.layer.undergroundHint")}</p>
        {/if}
        {#if minimap.base === "otmm"}
            <div class="mm-otmm">
                <button class="mm-btn" onclick={openOtmm} disabled={otmmLoading || otmmLocked}>{translate("minimap.btn.openOtmm")}</button>
                {#if otmmName}<span class="mm-file" title={minimap.otmmPath}>{otmmName}</span>{/if}
            </div>
        {/if}
    </section>

    <section>
        <h3>
            {translate("minimap.overlay.title")}
            <InfoTip id="mm-tip-overlays" topic={translate("minimap.overlay.title")} text={translate("minimap.tip.overlays")} />
        </h3>
        {#snippet overlayRow(o: OverlayRow, inGroup: boolean)}
            <label class="mm-row" class:mm-sub={inGroup} class:disabled={inGroup && !aboveGround}>
                <input type="checkbox" bind:checked={minimap.overlays[o.id]} aria-describedby="mm-tip-overlays" />
                <span>{o.label()}</span>
            </label>
        {/snippet}
        {@render overlayRow(markersRow, false)}
        <div role="group" aria-labelledby="mm-overlay-areas">
            <span class="mm-row mm-group-title" class:disabled={!aboveGround} id="mm-overlay-areas">{translate("minimap.areas.title")}</span>
            {#each areaRows as o (o.id)}
                {@render overlayRow(o, true)}
            {/each}
        </div>
        {@render overlayRow(npcsRow, false)}
        {#if !aboveGround}
            <p class="mm-hint">{translate("minimap.overlay.surfaceOnlyHint")}</p>
        {/if}
    </section>

    {#if minimap.overlays.markers}
        <section>
            <h3>{translate("minimap.overlay.markerTypes")}</h3>
            <div class="mm-types">
                {#each minimap.markerTypes as on, i (i)}
                    <button
                        class="mm-type"
                        class:off={!on}
                        onclick={() => toggleType(i)}
                        title={translate("minimap.marker.typeN", { type: i })}
                        aria-pressed={on}
                    >
                        <MarkerIcon type={i} />
                    </button>
                {/each}
            </div>
            <div class="mm-type-actions">
                <button class="mm-link" onclick={() => setAllTypes(true)}>{translate("minimap.overlay.allTypes")}</button>
                <button class="mm-link" onclick={() => setAllTypes(false)}>{translate("minimap.overlay.noTypes")}</button>
            </div>
        </section>
    {/if}

    {#if minimap.mapdat}
        <BackupsPanel />
        <section class="mm-meta">
            <span title={minimap.mapdat.map_path}>{minimap.mapdat.map_file}</span>
        </section>
    {/if}
</aside>

<style>
    .mm-panel {
        width: 220px;
        flex-shrink: 0;
        overflow-y: auto;
        border-right: 1px solid var(--border-color);
        background: var(--bg-secondary);
        padding: 0.6rem 0.75rem;
        display: flex;
        flex-direction: column;
        gap: 0.9rem;
        font-size: 0.85rem;
    }
    h3 {
        display: flex;
        align-items: center;
        gap: 0.4rem;
        margin: 0 0 0.35rem;
        font-size: 0.75rem;
        text-transform: uppercase;
        letter-spacing: 0.04em;
        color: var(--text-secondary);
    }
    .mm-row {
        display: flex;
        align-items: center;
        gap: 0.45rem;
        padding: 0.15rem 0;
        cursor: pointer;
    }
    .mm-row.disabled {
        opacity: 0.5;
    }
    .mm-group-title {
        cursor: default;
    }
    .mm-sub {
        padding-left: 1.2rem;
    }
    .mm-hint {
        margin: 0.3rem 0 0;
        font-size: 0.75rem;
        color: var(--text-muted);
    }
    .mm-otmm {
        display: flex;
        flex-direction: column;
        gap: 0.3rem;
        margin-top: 0.35rem;
    }
    .mm-file {
        font-size: 0.75rem;
        color: var(--text-muted);
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .mm-btn {
        background: var(--gradient-card);
        border: 1px solid var(--border-color);
        color: var(--text-primary);
        border-radius: var(--radius-md);
        padding: 0.3rem 0.6rem;
        cursor: pointer;
        font-size: 0.8rem;
    }
    .mm-types {
        display: grid;
        grid-template-columns: repeat(5, 1fr);
        gap: 0.25rem;
    }
    .mm-type {
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 0.25rem;
        background: var(--bg-primary);
        border: 1px solid var(--border-color);
        border-radius: var(--radius-md);
        cursor: pointer;
    }
    .mm-type.off {
        opacity: 0.3;
    }
    .mm-type-actions {
        display: flex;
        gap: 0.75rem;
        margin-top: 0.35rem;
    }
    .mm-link {
        background: none;
        border: none;
        padding: 0;
        color: var(--primary-accent);
        cursor: pointer;
        font-size: 0.78rem;
    }
    .mm-meta {
        margin-top: auto;
        font-size: 0.72rem;
        color: var(--text-muted);
        word-break: break-all;
    }
</style>
