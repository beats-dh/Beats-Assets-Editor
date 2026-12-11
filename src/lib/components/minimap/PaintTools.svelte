<script module lang="ts">
    /** Colours used by a map file (most used first), computed once per file. */
    let usedCache: { mapFile: string; colors: number[] } | null = null;
</script>

<script lang="ts">
    // Right panel in Paint mode: tools, brush sizes, the web-safe palette (the
    // colours the current map uses first), undo / redo and the region import.
    import InfoTip from "./InfoTip.svelte";
    import RegionImport from "./RegionImport.svelte";
    import {
        argbOf,
        BRUSH_SIZES,
        countWebSafe,
        editCounts,
        isVoid,
        rgbOf,
        rgbToHex,
        usedColors,
        VOID_ARGB,
        WEB_SAFE_RGB,
    } from "./mapEdits";
    import { minimap, type PaintTool } from "../../../stores/minimapState.svelte";
    import { decodeImage, errorMessage, getTileBmp, imagePixels } from "../../../services/minimapService";
    import { translate, type TranslationKey } from "../../../i18n";

    const tools: { id: PaintTool; key: TranslationKey; hint: TranslationKey }[] = [
        { id: "brush", key: "minimap.paint.tool.brush", hint: "minimap.paint.hint.brush" },
        { id: "eraser", key: "minimap.paint.tool.eraser", hint: "minimap.paint.hint.eraser" },
        { id: "picker", key: "minimap.paint.tool.picker", hint: "minimap.paint.hint.picker" },
        { id: "rect", key: "minimap.paint.tool.rect", hint: "minimap.paint.hint.rect" },
        { id: "import", key: "minimap.paint.tool.import", hint: "minimap.paint.hint.import" },
    ];
    /** Tile decodes in flight while collecting the used colours. */
    const USED_BATCH = 4;

    let used = $state<number[]>([]);
    let usedLoading = $state(false);
    let counts = $derived(editCounts(minimap.history.done));
    let toolHint = $derived(tools.find((t) => t.id === minimap.paintTool)?.hint ?? "minimap.paint.hint.brush");
    let blockedHint = $derived.by((): string => {
        if (!minimap.mapdat) return translate("minimap.paint.noMap");
        if (minimap.importDraft?.stage === "source") return "";
        return minimap.canPaint ? "" : translate("minimap.paint.floorsOnly");
    });
    let colorLabel = $derived(isVoid(minimap.paintColor) ? translate("minimap.paint.void") : rgbToHex(rgbOf(minimap.paintColor)));

    /**
     * The map's colours: exact web-safe pixels of the least detailed minimap
     * tiles of floors 0-7 (blended pixels of the downscale are skipped).
     */
    async function collectUsed(mapFile: string, isCancelled: () => boolean) {
        if (usedCache?.mapFile === mapFile) {
            used = usedCache.colors;
            return;
        }
        const minimapTiles = minimap.tiles.filter((t) => t.kind === "minimap" && t.exists && t.z <= 7);
        const scale = Math.max(...minimapTiles.map((t) => t.scale));
        const tiles = minimapTiles.filter((t) => t.scale === scale);
        const tally = new Map<number, number>();
        usedLoading = true;
        try {
            for (let i = 0; i < tiles.length; i += USED_BATCH) {
                const images = await Promise.all(tiles.slice(i, i + USED_BATCH).map(async (t) => decodeImage(await getTileBmp(t.path), "image/bmp")));
                if (isCancelled()) return;
                for (const img of images) countWebSafe(imagePixels(img, 0, 0, img.width, img.height, img.width, img.height), tally);
            }
            const colors = usedColors(tally);
            usedCache = { mapFile, colors };
            used = colors;
        } catch (e) {
            console.warn("used colours unavailable:", errorMessage(e));
        } finally {
            usedLoading = false;
        }
    }

    $effect(() => {
        const file = minimap.mapdat?.map_file;
        if (!file) {
            used = [];
            return;
        }
        let cancelled = false;
        void collectUsed(file, () => cancelled);
        return () => {
            cancelled = true;
        };
    });

    function setTool(id: PaintTool) {
        if (minimap.paintTool === "import" && id !== "import") minimap.cancelImport();
        minimap.paintTool = id;
    }

    function pickSwatch(argb: number) {
        minimap.paintColor = argb;
        if (minimap.paintTool !== "rect") minimap.paintTool = "brush";
    }
</script>

{#snippet swatch(rgb: number)}
    <button
        class="mm-swatch"
        class:active={minimap.paintColor === argbOf(rgb)}
        style:background-color={rgbToHex(rgb)}
        title={rgbToHex(rgb)}
        aria-label={rgbToHex(rgb)}
        onclick={() => pickSwatch(argbOf(rgb))}
    ></button>
{/snippet}

<aside class="mm-paint mm-mode-panel">
    <header class="mm-panel-head">
        <h3>{translate("minimap.paint.title", { floor: minimap.floor })}</h3>
        {#if blockedHint}<p class="mm-warn">{blockedHint}</p>{/if}
    </header>

    <div class="mm-panel-body">
        <section>
            <div class="mm-tools" role="group" aria-label={translate("minimap.paint.tools")}>
                {#each tools as t (t.id)}
                    <button class="mm-btn" class:active={minimap.paintTool === t.id} aria-pressed={minimap.paintTool === t.id} onclick={() => setTool(t.id)}
                        >{translate(t.key)}</button
                    >
                {/each}
                <InfoTip topic={translate("minimap.paint.tools")} text={translate("minimap.tip.paintTools")} />
            </div>
            <p class="mm-hint">{translate(toolHint)}</p>
        </section>

        {#if minimap.paintTool === "brush" || minimap.paintTool === "eraser"}
            <section>
                <span class="mm-label">
                    {translate("minimap.paint.size")}
                    <InfoTip topic={translate("minimap.paint.size")} text={translate("minimap.tip.brushSize")} />
                </span>
                <div class="mm-tools" role="group" aria-label={translate("minimap.paint.size")}>
                    {#each BRUSH_SIZES as s (s)}
                        <button class="mm-btn" class:active={minimap.brushSize === s} aria-pressed={minimap.brushSize === s} onclick={() => (minimap.brushSize = s)}
                            >{s}×{s}</button
                        >
                    {/each}
                </div>
            </section>
        {/if}

        {#if minimap.paintTool === "import"}
            <RegionImport />
        {:else}
            <section>
                <span class="mm-label">{translate("minimap.paint.color")}</span>
                <div class="mm-current">
                    <span class="mm-swatch big" class:void={isVoid(minimap.paintColor)} style:background-color={isVoid(minimap.paintColor) ? undefined : rgbToHex(rgbOf(minimap.paintColor))}
                    ></span>
                    <span>{colorLabel}</span>
                </div>
            </section>

            <section>
                <span class="mm-label">
                    {usedLoading ? translate("minimap.paint.usedLoading") : translate("minimap.paint.used", { count: used.length })}
                </span>
                <div class="mm-palette">
                    <button
                        class="mm-swatch void"
                        class:active={minimap.paintColor === VOID_ARGB}
                        title={translate("minimap.paint.void")}
                        aria-label={translate("minimap.paint.void")}
                        onclick={() => pickSwatch(VOID_ARGB)}
                    ></button>
                    {#each used as rgb (rgb)}
                        {@render swatch(rgb)}
                    {/each}
                </div>
            </section>

            <section>
                <span class="mm-label">{translate("minimap.paint.allColors")}</span>
                <div class="mm-palette">
                    {#each WEB_SAFE_RGB as rgb (rgb)}
                        {@render swatch(rgb)}
                    {/each}
                </div>
            </section>
        {/if}
    </div>

    <footer class="mm-foot">
        <div class="mm-tools">
            <button class="mm-btn" onclick={() => minimap.undo()} disabled={minimap.history.done.length === 0} title={translate("minimap.paint.undoTitle")}
                >{translate("minimap.paint.undo")}</button
            >
            <button class="mm-btn" onclick={() => minimap.redo()} disabled={minimap.history.undone.length === 0} title={translate("minimap.paint.redoTitle")}
                >{translate("minimap.paint.redo")}</button
            >
        </div>
        <span class="mm-hint">{translate("minimap.paint.staged", { strokes: counts.strokes, imports: counts.imports })}</span>
    </footer>
</aside>

<style>
    section {
        display: flex;
        flex-direction: column;
        gap: 0.35rem;
    }
    .mm-label {
        display: flex;
        align-items: center;
        gap: 0.4rem;
        font-size: 0.72rem;
        color: var(--text-secondary);
        text-transform: uppercase;
    }
    .mm-tools {
        display: flex;
        flex-wrap: wrap;
        align-items: center;
        gap: 0.25rem;
    }
    .mm-btn {
        background: var(--gradient-card);
        border: 1px solid var(--border-color);
        color: var(--text-primary);
        border-radius: var(--radius-md);
        padding: 0.3rem 0.55rem;
        cursor: pointer;
        font-size: 0.8rem;
    }
    .mm-btn.active {
        border-color: var(--primary-accent);
        background: var(--primary-accent);
        color: #fff;
    }
    .mm-btn:disabled {
        opacity: 0.5;
        cursor: default;
    }
    .mm-hint {
        margin: 0;
        font-size: 0.75rem;
        color: var(--text-muted);
    }
    .mm-warn {
        margin: 0;
        font-size: 0.75rem;
        color: #f0b429;
    }
    .mm-current {
        display: flex;
        align-items: center;
        gap: 0.5rem;
        font-variant-numeric: tabular-nums;
    }
    .mm-palette {
        display: grid;
        grid-template-columns: repeat(18, 1fr);
        gap: 1px;
    }
    .mm-swatch {
        aspect-ratio: 1;
        min-width: 0;
        padding: 0;
        border: 1px solid rgba(0, 0, 0, 0.35);
        cursor: pointer;
    }
    .mm-swatch.big {
        width: 1.6rem;
        height: 1.6rem;
        border-radius: var(--radius-md);
    }
    .mm-swatch.void {
        background-color: #fff;
        background-image: linear-gradient(45deg, #bbb 25%, transparent 25%, transparent 75%, #bbb 75%),
            linear-gradient(45deg, #bbb 25%, transparent 25%, transparent 75%, #bbb 75%);
        background-size: 8px 8px;
        background-position:
            0 0,
            4px 4px;
    }
    .mm-swatch.active {
        outline: 2px solid var(--primary-accent);
        outline-offset: 1px;
        position: relative;
        z-index: 1;
    }
    .mm-foot {
        border-top: 1px solid var(--border-color);
        padding: 0.5rem 0.75rem;
        display: flex;
        flex-direction: column;
        gap: 0.35rem;
    }
</style>
