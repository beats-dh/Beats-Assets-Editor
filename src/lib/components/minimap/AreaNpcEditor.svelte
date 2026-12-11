<script lang="ts">
    // Right panel in Areas mode: the areas list (shared ZoneTree: AREA →
    // SUBAREAs) with the selected area's details (name, alias, reject
    // donations, label position, delete), and the NPCs of the viewed floor
    // (add by clicking the map, drag, rename, subarea, delete). Every change is
    // staged until the map Save.
    import { tick, untrack } from "svelte";
    import InfoTip from "./InfoTip.svelte";
    import ZoneTree, { AREA_TYPE_KEYS } from "./ZoneTree.svelte";
    import { parentAreas } from "./minimapMath";
    import { minimap } from "../../../stores/minimapState.svelte";
    import { confirmLines, type AreaDto } from "../../../services/minimapService";
    import { translate } from "../../../i18n";

    let tab = $state<"areas" | "npcs">("areas");
    let search = $state("");
    let list = $state<HTMLDivElement | null>(null);

    let byId = $derived(new Map(minimap.areas.map((a) => [a.area_id, a])));
    let parentOf = $derived(parentAreas(minimap.areas));

    let selectedArea = $derived(minimap.selectedAreaId === null ? null : (byId.get(minimap.selectedAreaId) ?? null));
    let subareaOptions = $derived(
        minimap.areas
            .filter((a) => a.area_type === "subarea")
            .map((a) => ({ id: a.area_id, label: zonePath(a.area_id) }))
            .sort((a, b) => a.label.localeCompare(b.label)),
    );

    let floorNpcs = $derived(minimap.npcs.filter((n) => n.z === minimap.floor));
    let npcRows = $derived.by(() => {
        const q = search.trim().toLowerCase();
        return q ? floorNpcs.filter((n) => n.name.toLowerCase().includes(q)) : floorNpcs;
    });
    let selectedNpc = $derived(minimap.selectedNpcId === null ? null : (minimap.npcs.find((n) => n.id === minimap.selectedNpcId) ?? null));

    function zonePath(id: number): string {
        const name = byId.get(id)?.name || `#${id}`;
        const parentId = parentOf.get(id);
        const parent = parentId === undefined ? undefined : byId.get(parentId)?.name;
        return parent && parent !== name ? `${parent} › ${name}` : name;
    }

    // A label picked on the map: show the areas tab (ZoneTree brings its row into view).
    $effect(() => {
        if (minimap.selectedAreaId !== null) untrack(() => (tab = "areas"));
    });

    // An NPC picked on the map: show its tab and row.
    $effect(() => {
        const id = minimap.selectedNpcId;
        if (id === null) return;
        untrack(() => (tab = "npcs"));
        void tick().then(() => list?.querySelector<HTMLElement>(`[data-npc-id="${id}"]`)?.scrollIntoView({ block: "nearest" }));
    });

    function setTab(t: "areas" | "npcs") {
        tab = t;
        search = "";
        if (t === "areas") minimap.addingNpc = false;
    }

    function setRejectDonations(a: AreaDto, on: boolean) {
        // Unchecked goes back to the loaded value when that was an explicit false.
        const loaded = minimap.mapdat?.areas.find((x) => x.area_id === a.area_id)?.reject_donations;
        minimap.updateArea(a.area_id, { reject_donations: on ? true : loaded === false ? false : null });
    }

    async function deleteArea(a: AreaDto) {
        const ids = minimap.areaIdsToDelete(a.area_id);
        const lines = [translate("minimap.areas.delete.what", { name: a.name || `#${a.area_id}`, subareas: ids.length - 1 })];
        const npcs = minimap.npcsInSubareas(ids);
        if (npcs > 0) lines.push(translate("minimap.areas.delete.npcs", { count: npcs }));
        lines.push(translate("minimap.areas.delete.masks"));
        if (await confirmLines(lines, translate("minimap.areas.delete.title"), translate("minimap.areas.delete.confirm"))) minimap.deleteAreas(ids);
    }

    async function clearAreas() {
        const ids = minimap.areas.map((a) => a.area_id);
        const lines = [translate("minimap.areas.clear.what", { count: ids.length })];
        const npcs = minimap.npcsInSubareas(ids);
        if (npcs > 0) lines.push(translate("minimap.areas.delete.npcs", { count: npcs }));
        lines.push(translate("minimap.areas.delete.masks"));
        if (await confirmLines(lines, translate("minimap.areas.clear.title"), translate("minimap.areas.clear.confirm"))) minimap.clearAreas();
    }

    async function clearNpcs() {
        const ok = await confirmLines([translate("minimap.npcs.clear.what", { count: minimap.npcs.length })], translate("minimap.npcs.clear.title"), translate("minimap.npcs.clear.confirm"));
        if (ok) minimap.clearNpcs();
    }

    function pickNpc(id: number) {
        minimap.selectedNpcId = id;
        const n = minimap.npcs.find((x) => x.id === id);
        if (n) minimap.centerOn(n.x, n.y);
    }
</script>

<aside class="mm-areas mm-mode-panel">
    <header class="mm-head">
        <div class="mm-tabs" role="tablist">
            <button class="mm-tab" class:active={tab === "areas"} role="tab" aria-selected={tab === "areas"} onclick={() => setTab("areas")}
                >{translate("minimap.areas.tab", { count: minimap.areas.length })}</button
            >
            <button class="mm-tab" class:active={tab === "npcs"} role="tab" aria-selected={tab === "npcs"} onclick={() => setTab("npcs")}
                >{translate("minimap.npcs.tab", { count: floorNpcs.length, floor: minimap.floor })}</button
            >
        </div>
        {#if tab === "npcs"}
            <input class="mm-input" type="search" bind:value={search} placeholder={translate("minimap.npcs.search")} aria-label={translate("minimap.npcs.search")} />
            <div class="mm-row">
                <button class="mm-btn" class:active={minimap.addingNpc} aria-pressed={minimap.addingNpc} onclick={() => (minimap.addingNpc = !minimap.addingNpc)}
                    >{translate("minimap.npcs.add")}</button
                >
                <span class="mm-hint">{translate(minimap.addingNpc ? "minimap.npcs.addHint" : "minimap.npcs.dragHint")}</span>
            </div>
        {:else}
            <span class="mm-hint">{translate("minimap.areas.dragHint")}</span>
        {/if}
    </header>

    {#if tab === "areas"}
        <ZoneTree />
    {:else}
        <div class="mm-list" bind:this={list}>
            {#if npcRows.length === 0}
                <p class="mm-empty">{translate("minimap.npcs.empty")}</p>
            {/if}
            {#each npcRows as n (n.id)}
                <button class="mm-item" class:active={n.id === minimap.selectedNpcId} data-npc-id={n.id} onclick={() => pickNpc(n.id)}>
                    <span class="mm-name">{n.name || translate("minimap.npcs.noName")}</span>
                    <span class="mm-meta">{n.x}, {n.y}</span>
                </button>
            {/each}
        </div>
    {/if}

    {#if tab === "areas" && selectedArea}
        {@const a = selectedArea}
        <section class="mm-details">
            <span class="mm-meta">{translate(AREA_TYPE_KEYS[a.area_type])} · #{a.area_id}</span>
            <label class="mm-label" for="mm-area-name">{translate("minimap.areas.name")}</label>
            <input id="mm-area-name" class="mm-input" type="text" value={a.name} oninput={(e) => minimap.updateArea(a.area_id, { name: e.currentTarget.value })} />
            <div class="mm-row">
                <label class="mm-label" for="mm-area-alias">{translate("minimap.areas.alias")}</label>
                <InfoTip id="mm-tip-alias" topic={translate("minimap.areas.alias")} text={translate("minimap.tip.alias")} />
            </div>
            <input
                id="mm-area-alias"
                class="mm-input"
                type="text"
                value={a.alias ?? ""}
                aria-describedby="mm-tip-alias"
                oninput={(e) => minimap.updateArea(a.area_id, { alias: e.currentTarget.value === "" ? null : e.currentTarget.value })}
            />
            <div class="mm-row">
                <label class="mm-check">
                    <input type="checkbox" checked={a.reject_donations === true} aria-describedby="mm-tip-donations" onchange={(e) => setRejectDonations(a, e.currentTarget.checked)} />
                    <span>{translate("minimap.areas.rejectDonations")}</span>
                </label>
                <InfoTip id="mm-tip-donations" topic={translate("minimap.areas.rejectDonations")} text={translate("minimap.tip.rejectDonations")} />
            </div>
            <div class="mm-row">
                <span class="mm-meta">
                    {a.label
                        ? translate("minimap.areas.labelAt", { x: a.label.x, y: a.label.y, z: a.label.z })
                        : translate("minimap.areas.labelAuto")}
                </span>
                <InfoTip topic={translate("minimap.areas.labelReset")} text={translate("minimap.tip.labelPos")} />
            </div>
            <div class="mm-row">
                {#if a.label}
                    <button class="mm-btn" onclick={() => minimap.updateArea(a.area_id, { label: null })}>{translate("minimap.areas.labelReset")}</button>
                {/if}
                <button class="mm-btn danger" onclick={() => deleteArea(a)}>{translate("minimap.areas.delete.confirm")}</button>
            </div>
        </section>
    {/if}

    {#if tab === "npcs" && selectedNpc}
        {@const n = selectedNpc}
        <section class="mm-details">
            <span class="mm-meta">{translate("minimap.hover.position", { x: n.x, y: n.y, z: n.z })}</span>
            <label class="mm-label" for="mm-npc-name">{translate("minimap.npcs.name")}</label>
            <input id="mm-npc-name" class="mm-input" type="text" value={n.name} oninput={(e) => minimap.updateNpc(n.id, { name: e.currentTarget.value })} />
            <label class="mm-label" for="mm-npc-subarea">{translate("minimap.npcs.subarea")}</label>
            <select
                id="mm-npc-subarea"
                class="mm-input"
                value={n.subarea_id === null ? "" : String(n.subarea_id)}
                onchange={(e) => minimap.updateNpc(n.id, { subarea_id: e.currentTarget.value === "" ? null : Number.parseInt(e.currentTarget.value, 10) })}
            >
                <option value="">{translate("minimap.npcs.noSubarea")}</option>
                {#if n.subarea_id !== null && !byId.has(n.subarea_id)}
                    <option value={String(n.subarea_id)}>#{n.subarea_id}</option>
                {/if}
                {#each subareaOptions as o (o.id)}
                    <option value={String(o.id)}>{o.label}</option>
                {/each}
            </select>
            <div class="mm-row">
                <button class="mm-btn danger" onclick={() => minimap.deleteNpc(n.id)}>{translate("minimap.npcs.delete")}</button>
            </div>
        </section>
    {/if}

    <footer class="mm-foot">
        {#if tab === "areas"}
            <button class="mm-btn danger" onclick={clearAreas} disabled={minimap.areas.length === 0}>{translate("minimap.areas.clear.confirm")}</button>
        {:else}
            <button class="mm-btn danger" onclick={clearNpcs} disabled={minimap.npcs.length === 0}>{translate("minimap.npcs.clear.confirm")}</button>
        {/if}
    </footer>
</aside>

<style>
    .mm-head {
        padding: 0.6rem 0.75rem;
        border-bottom: 1px solid var(--border-color);
        display: flex;
        flex-direction: column;
        gap: 0.4rem;
    }
    .mm-tabs {
        display: flex;
        gap: 0.25rem;
    }
    .mm-tab {
        flex: 1;
        background: none;
        border: none;
        border-bottom: 2px solid transparent;
        color: var(--text-secondary);
        padding: 0.3rem 0.2rem;
        cursor: pointer;
        font-size: 0.78rem;
    }
    .mm-tab.active {
        color: var(--text-primary);
        border-bottom-color: var(--primary-accent);
    }
    .mm-input {
        width: 100%;
        box-sizing: border-box;
        background: var(--bg-primary);
        border: 1px solid var(--border-color);
        color: var(--text-primary);
        border-radius: var(--radius-md);
        padding: 0.35rem 0.5rem;
    }
    .mm-row {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 0.4rem;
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
    .mm-btn.active {
        border-color: var(--primary-accent);
        background: var(--primary-accent);
        color: #fff;
    }
    .mm-btn.danger {
        background: transparent;
        border-color: #c0392b;
        color: #e74c3c;
    }
    .mm-btn:disabled {
        opacity: 0.5;
        cursor: default;
    }
    .mm-hint {
        font-size: 0.75rem;
        color: var(--text-muted);
    }
    .mm-list {
        flex: 1;
        min-height: 120px;
        overflow-y: auto;
    }
    .mm-item {
        width: 100%;
        display: flex;
        align-items: center;
        gap: 0.5rem;
        padding: 0.3rem 0.75rem;
        background: none;
        border: none;
        border-bottom: 1px solid var(--border-color);
        color: inherit;
        text-align: left;
        cursor: pointer;
        font-size: 0.82rem;
    }
    .mm-item.active {
        background: var(--primary-accent);
        color: #fff;
    }
    .mm-item:hover {
        text-decoration: underline;
    }
    .mm-empty {
        color: var(--text-muted);
        text-align: center;
        padding: 1rem;
        margin: 0;
    }
    .mm-name {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .mm-meta {
        font-size: 0.75rem;
        opacity: 0.75;
        font-variant-numeric: tabular-nums;
    }
    .mm-details {
        border-top: 1px solid var(--border-color);
        padding: 0.6rem 0.75rem;
        display: flex;
        flex-direction: column;
        gap: 0.35rem;
    }
    .mm-label {
        font-size: 0.72rem;
        color: var(--text-secondary);
        text-transform: uppercase;
    }
    .mm-check {
        display: flex;
        align-items: center;
        gap: 0.4rem;
        cursor: pointer;
    }
    .mm-foot {
        border-top: 1px solid var(--border-color);
        padding: 0.5rem 0.75rem;
    }
</style>
