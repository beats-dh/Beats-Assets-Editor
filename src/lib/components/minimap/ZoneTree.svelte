<script module lang="ts">
    import type { TranslationKey } from "../../../i18n";
    import type { AreaDto } from "../../../services/minimapService";

    /** Label of each map.dat area type. */
    export const AREA_TYPE_KEYS: Record<AreaDto["area_type"], TranslationKey> = {
        area: "minimap.areas.type.area",
        subarea: "minimap.areas.type.subarea",
        none: "minimap.areas.type.none",
    };
</script>

<script lang="ts">
    // Areas list (AREA → SUBAREA: name, alias), searchable — the client's
    // "zones" are these areas / subareas. Picking an entry selects it
    // (`selectedAreaId`, shared with the Areas & NPCs editor and the map's area
    // highlight) and frames it on the map; the subarea under the pointer on
    // the map highlights its row. A selection made on the map (a label in
    // Areas mode) expands and scrolls to its row.
    import { tick, untrack } from "svelte";
    import { parentAreas } from "./minimapMath";
    import { minimap } from "../../../stores/minimapState.svelte";
    import { translate } from "../../../i18n";

    interface TreeNode {
        area: AreaDto;
        children: AreaDto[];
    }

    let search = $state("");
    let expanded = $state.raw<ReadonlySet<number>>(new Set());
    let list = $state<HTMLDivElement | null>(null);

    let byId = $derived(new Map(minimap.areas.map((a) => [a.area_id, a])));
    let parentOf = $derived(parentAreas(minimap.areas));
    /** The parent of the hovered subarea: its row lights up while the subarea row is collapsed. */
    let hoverParent = $derived(minimap.hoverZoneId === null ? undefined : parentOf.get(minimap.hoverZoneId));

    const byName = (a: AreaDto, b: AreaDto) => a.name.localeCompare(b.name) || a.area_id - b.area_id;

    /** AREAs with their SUBAREAs, then everything no AREA lists (one node each). */
    let tree = $derived.by((): TreeNode[] => {
        const parents = minimap.areas.filter((a) => a.area_type === "area").sort(byName);
        const listed = new Set(parents.flatMap((p) => p.subarea_ids));
        const nodes: TreeNode[] = parents.map((p) => ({
            area: p,
            children: p.subarea_ids.flatMap((id) => byId.get(id) ?? []).sort(byName),
        }));
        for (const a of minimap.areas.filter((x) => x.area_type !== "area" && !listed.has(x.area_id)).sort(byName)) nodes.push({ area: a, children: [] });
        return nodes;
    });

    const matches = (a: AreaDto, q: string) => a.name.toLowerCase().includes(q) || (a.alias ?? "").toLowerCase().includes(q) || String(a.area_id) === q;

    let rows = $derived.by((): TreeNode[] => {
        const q = search.trim().toLowerCase();
        if (!q) return tree;
        return tree.flatMap((n) => {
            if (matches(n.area, q)) return [n];
            const children = n.children.filter((c) => matches(c, q));
            return children.length > 0 ? [{ area: n.area, children }] : [];
        });
    });

    function toggle(id: number) {
        const next = new Set(expanded);
        if (next.has(id)) next.delete(id);
        else next.add(id);
        expanded = next;
    }

    function pick(a: AreaDto) {
        if (!minimap.focusZone(a.area_id)) minimap.setStatus(translate("minimap.areas.noPosition", { name: a.name || `#${a.area_id}` }));
    }

    // Selected elsewhere (a label on the map): open its parent and bring the row into view.
    $effect(() => {
        const id = minimap.selectedAreaId;
        if (id === null) return;
        untrack(() => {
            const parent = parentOf.get(id);
            if (parent !== undefined && !expanded.has(parent)) expanded = new Set([...expanded, parent]);
        });
        void tick().then(() => list?.querySelector<HTMLElement>(`[data-area-id="${id}"]`)?.scrollIntoView({ block: "nearest" }));
    });
</script>

{#snippet entry(a: AreaDto, meta: string)}
    <button class="mm-item" onclick={() => pick(a)}>
        <span class="mm-name">{a.name || `#${a.area_id}`}</span>
        {#if a.alias}<span class="mm-alias" title={a.alias}>{a.alias}</span>{/if}
        <span class="mm-meta">{meta}</span>
    </button>
{/snippet}

<div class="mm-zones">
    <input class="mm-input" type="search" bind:value={search} placeholder={translate("minimap.areas.search")} aria-label={translate("minimap.areas.search")} />
    <div class="mm-list" bind:this={list}>
        {#if rows.length === 0}
            <p class="mm-empty">{translate("minimap.areas.empty")}</p>
        {/if}
        {#each rows as node (node.area.area_id)}
            {@const a = node.area}
            {@const open = expanded.has(a.area_id) || search.trim() !== ""}
            <div
                class="mm-item-row"
                class:active={a.area_id === minimap.selectedAreaId}
                class:hovered={a.area_id === minimap.hoverZoneId || (!open && a.area_id === hoverParent)}
                data-area-id={a.area_id}
            >
                {#if node.children.length > 0}
                    <button class="mm-caret" onclick={() => toggle(a.area_id)} aria-expanded={open} aria-label={translate("minimap.areas.expand")}>{open ? "▾" : "▸"}</button>
                {:else}
                    <span class="mm-caret"></span>
                {/if}
                {@render entry(a, node.children.length > 0 ? String(node.children.length) : translate(AREA_TYPE_KEYS[a.area_type]))}
            </div>
            {#if open}
                {#each node.children as c (c.area_id)}
                    <div class="mm-item-row child" class:active={c.area_id === minimap.selectedAreaId} class:hovered={c.area_id === minimap.hoverZoneId} data-area-id={c.area_id}>
                        {@render entry(c, `#${c.area_id}`)}
                    </div>
                {/each}
            {/if}
        {/each}
    </div>
</div>

<style>
    .mm-zones {
        flex: 1;
        min-height: 0;
        display: flex;
        flex-direction: column;
    }
    .mm-input {
        margin: 0.5rem 0.75rem;
        width: calc(100% - 1.5rem);
        box-sizing: border-box;
        background: transparent;
        border: 1px solid var(--border-color);
        color: var(--text-primary);
        border-radius: var(--radius-md);
        padding: 0.35rem 0.5rem;
    }
    .mm-list {
        flex: 1;
        min-height: 120px;
        overflow-y: auto;
        border-top: 1px solid var(--border-color);
    }
    .mm-empty {
        color: var(--text-muted);
        text-align: center;
        padding: 1rem;
        margin: 0;
    }
    .mm-item-row {
        display: flex;
        align-items: center;
        border-bottom: 1px solid var(--border-color);
    }
    .mm-item-row.child {
        padding-left: 1.4rem;
    }
    .mm-item-row.hovered {
        box-shadow: inset 3px 0 0 #ffd015;
        background: rgba(255, 208, 21, 0.1);
    }
    .mm-item-row.active {
        background: var(--primary-accent);
        color: #fff;
    }
    .mm-caret {
        width: 1.4rem;
        flex-shrink: 0;
        background: none;
        border: none;
        color: inherit;
        cursor: pointer;
        padding: 0;
        text-align: center;
    }
    .mm-item {
        flex: 1;
        min-width: 0;
        display: flex;
        align-items: center;
        gap: 0.5rem;
        padding: 0.3rem 0.75rem 0.3rem 0;
        background: none;
        border: none;
        color: inherit;
        text-align: left;
        cursor: pointer;
        font-size: 0.82rem;
    }
    .mm-item:hover .mm-name {
        text-decoration: underline;
    }
    .mm-name {
        flex: 1;
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .mm-alias {
        max-width: 40%;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
        font-size: 0.72rem;
        font-style: italic;
        opacity: 0.75;
    }
    .mm-meta {
        font-size: 0.75rem;
        opacity: 0.75;
        font-variant-numeric: tabular-nums;
    }
</style>
