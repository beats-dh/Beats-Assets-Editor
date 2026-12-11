<script lang="ts">
    // Right panel: markers of the current floor (search), synced with the map
    // selection, and the details editor (Markers mode).
    import { tick } from "svelte";
    import MarkerIcon from "./MarkerIcon.svelte";
    import { MARKER_TYPE_COUNT } from "./minimapMath";
    import { minimap } from "../../../stores/minimapState.svelte";
    import { translate } from "../../../i18n";

    let search = $state("");
    let list = $state<HTMLDivElement | null>(null);

    let onFloor = $derived(minimap.markers.filter((m) => m.z === minimap.floor));
    let rows = $derived.by(() => {
        const q = search.trim().toLowerCase();
        return q ? onFloor.filter((m) => m.description.toLowerCase().includes(q)) : onFloor;
    });
    let selected = $derived(minimap.selected);
    let editable = $derived(minimap.mode === "markers");
    const typeIds = Array.from({ length: MARKER_TYPE_COUNT }, (_, i) => i);

    function pick(id: number) {
        minimap.select(id);
        const m = minimap.selected;
        if (m) minimap.centerOn(m.x, m.y);
    }

    // A marker picked on the map: bring its row into view.
    $effect(() => {
        const id = minimap.selectedId;
        if (id === null || !list) return;
        void tick().then(() => {
            const row = list?.querySelector<HTMLElement>(`[data-marker-id="${id}"]`);
            row?.scrollIntoView({ block: "nearest" });
        });
    });
</script>

<aside class="mm-inspector">
    <header class="mm-head">
        <h3>{translate("minimap.inspector.title", { count: onFloor.length, floor: minimap.floor })}</h3>
        <input class="mm-search" type="search" bind:value={search} placeholder={translate("minimap.search.markers")} />
    </header>

    <div class="mm-list" bind:this={list}>
        {#if !minimap.markersLoaded}
            <p class="mm-empty">…</p>
        {:else if rows.length === 0}
            <p class="mm-empty">
                {translate(minimap.markers.length === 0 ? "minimap.empty.markers" : "minimap.empty.markersFloor")}
            </p>
        {:else}
            {#each rows as m (m.id)}
                <button
                    class="mm-item"
                    class:active={m.id === minimap.selectedId}
                    data-marker-id={m.id}
                    onclick={() => pick(m.id)}
                >
                    <MarkerIcon type={m.type} />
                    <span class="mm-desc">{m.description || translate("minimap.marker.noDescription")}</span>
                    <span class="mm-pos">{m.x}, {m.y}</span>
                </button>
            {/each}
        {/if}
    </div>

    {#if selected}
        {@const m = selected}
        <section class="mm-details">
            <div class="mm-details-head">
                <MarkerIcon type={m.type} size={22} />
                <span class="mm-pos">{m.x}, {m.y}, {m.z}</span>
            </div>
            {#if editable}
                <span class="mm-label">{translate("minimap.col.type")}</span>
                <div class="mm-types">
                    {#each typeIds as t (t)}
                        <button
                            class="mm-type"
                            class:active={m.type === t}
                            onclick={() => minimap.updateMarker(m.id, { type: t })}
                            title={translate("minimap.marker.typeN", { type: t })}
                            aria-pressed={m.type === t}
                        >
                            <MarkerIcon type={t} />
                        </button>
                    {/each}
                </div>
                <label class="mm-label" for="mm-marker-desc">{translate("minimap.col.description")}</label>
                <input
                    id="mm-marker-desc"
                    class="mm-search"
                    type="text"
                    value={m.description}
                    oninput={(e) => minimap.updateMarker(m.id, { description: e.currentTarget.value })}
                />
                <button class="mm-delete" onclick={() => minimap.deleteMarker(m.id)}>{translate("minimap.marker.delete")}</button>
            {:else}
                <p class="mm-desc-full">{m.description || translate("minimap.marker.noDescription")}</p>
                <p class="mm-hint">
                    {minimap.markersFile
                        ? translate("minimap.markers.readOnly", { path: minimap.markersFile })
                        : translate("minimap.marker.editHint")}
                </p>
            {/if}
        </section>
    {/if}
</aside>

<style>
    .mm-inspector {
        display: flex;
        flex-direction: column;
        min-height: 0;
    }
    .mm-head {
        padding: 0.6rem 0.75rem;
        border-bottom: 1px solid var(--border-color);
        display: flex;
        flex-direction: column;
        gap: 0.4rem;
    }
    h3 {
        margin: 0;
        font-size: 0.75rem;
        text-transform: uppercase;
        letter-spacing: 0.04em;
        color: var(--text-secondary);
    }
    .mm-search {
        width: 100%;
        box-sizing: border-box;
        background: var(--bg-primary);
        border: 1px solid var(--border-color);
        color: var(--text-primary);
        border-radius: var(--radius-md);
        padding: 0.35rem 0.5rem;
    }
    .mm-list {
        flex: 1;
        min-height: 120px;
        overflow-y: auto;
    }
    .mm-empty {
        color: var(--text-muted);
        text-align: center;
        padding: 1rem;
        margin: 0;
    }
    .mm-item {
        display: flex;
        align-items: center;
        gap: 0.5rem;
        width: 100%;
        padding: 0.3rem 0.75rem;
        background: none;
        border: none;
        border-bottom: 1px solid var(--border-color);
        color: var(--text-primary);
        text-align: left;
        cursor: pointer;
        font-size: 0.82rem;
    }
    .mm-item:hover {
        background: var(--bg-primary);
    }
    .mm-item.active {
        background: var(--primary-accent);
        color: #fff;
    }
    .mm-desc {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .mm-pos {
        font-size: 0.75rem;
        opacity: 0.75;
        font-variant-numeric: tabular-nums;
    }
    .mm-details {
        border-top: 1px solid var(--border-color);
        padding: 0.6rem 0.75rem;
        display: flex;
        flex-direction: column;
        gap: 0.4rem;
    }
    .mm-details-head {
        display: flex;
        align-items: center;
        gap: 0.5rem;
    }
    .mm-label {
        font-size: 0.72rem;
        color: var(--text-secondary);
        text-transform: uppercase;
    }
    .mm-types {
        display: grid;
        grid-template-columns: repeat(10, 1fr);
        gap: 0.2rem;
    }
    .mm-type {
        display: flex;
        align-items: center;
        justify-content: center;
        padding: 0.2rem;
        background: var(--bg-primary);
        border: 1px solid var(--border-color);
        border-radius: var(--radius-md);
        cursor: pointer;
    }
    .mm-type.active {
        border-color: var(--primary-accent);
        box-shadow: 0 0 0 1px var(--primary-accent);
    }
    .mm-delete {
        align-self: flex-start;
        margin-top: 0.2rem;
        background: transparent;
        border: 1px solid #c0392b;
        color: #e74c3c;
        border-radius: var(--radius-md);
        padding: 0.3rem 0.7rem;
        cursor: pointer;
    }
    .mm-desc-full {
        margin: 0;
        word-break: break-word;
    }
    .mm-hint {
        margin: 0;
        font-size: 0.75rem;
        color: var(--text-muted);
    }
</style>
