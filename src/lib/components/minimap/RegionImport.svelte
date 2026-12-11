<script lang="ts">
    // Region import (Paint mode, Import tool): pick an .otmm (source floor + a
    // rectangle dragged on its preview, shown as the base layer) or a PNG (1 px
    // = 1 field, the whole image, previewed with the commit's colour rule),
    // place it on the map by click / drag (an .otmm region starts at its own
    // coordinates) and stage it as an import.
    import { open } from "@tauri-apps/plugin-dialog";
    import { untrack } from "svelte";
    import InfoTip from "./InfoTip.svelte";
    import { clampDest, destFits, isEditFloor, MAX_EDIT_FLOOR, quantizePngPixels } from "./mapEdits";
    import { GROUND_FLOOR, screenToWorld } from "./minimapMath";
    import { minimap, type ImportDraft } from "../../../stores/minimapState.svelte";
    import { decodeImage, errorMessage, fileName, imageDimensions, imagePixels, otmmInfo, readImportPng, renderOtmm } from "../../../services/minimapService";
    import { translate } from "../../../i18n";

    /** Largest .otmm floor render (px per side) the import pixels are cut from. */
    const OTMM_RENDER_MAX = 16384;

    let loading = $state(false);
    let draft = $derived(minimap.importDraft);
    let fits = $derived.by(() => {
        const d = draft;
        const g = minimap.grid;
        return !!(d?.src && d.dest && g && destFits(g, d.dest, d.src.w, d.src.h));
    });
    /** The cut .otmm region holds no colour at all (the import would only erase). */
    let allVoid = $derived.by(() => {
        const px = draft?.pixels;
        if (!px) return false;
        for (let i = 3; i < px.length; i += 4) if (px[i] !== 0) return false;
        return true;
    });
    let gridText = $derived.by(() => {
        const g = minimap.grid;
        return g ? translate("minimap.import.outside", { x0: g.origin_x, x1: g.end_x - 1, y0: g.origin_y, y1: g.end_y - 1, z: MAX_EDIT_FLOOR }) : "";
    });

    /** Message for a region larger than the grid (it can never be placed). */
    function tooBig(w: number, h: number): string {
        const g = minimap.grid;
        return g ? translate("minimap.import.tooBig", { w, h, gw: g.end_x - g.origin_x, gh: g.end_y - g.origin_y }) : "";
    }

    function patch(p: Partial<ImportDraft>) {
        const d = minimap.importDraft;
        if (d) minimap.setImportDraft({ ...d, ...p });
    }

    // Source stage: the viewed floor is the source floor. Destination stage:
    // the destination floor follows the viewed floor.
    $effect(() => {
        const d = minimap.importDraft;
        const z = minimap.floor;
        if (!d) return;
        untrack(() => {
            if (d.stage === "source" && d.srcZ !== z) patch({ srcZ: z });
            if (d.stage === "dest" && d.dest && d.dest.z !== z) patch({ dest: { ...d.dest, z } });
        });
    });

    function base64Bytes(b64: string): ArrayBuffer {
        return Uint8Array.from(atob(b64), (c) => c.codePointAt(0) ?? 0).buffer;
    }

    function canvasOf(pixels: Uint8ClampedArray, w: number, h: number): HTMLCanvasElement {
        const canvas = document.createElement("canvas");
        canvas.width = w;
        canvas.height = h;
        const ctx = canvas.getContext("2d");
        if (ctx) {
            const data = ctx.createImageData(w, h);
            data.data.set(pixels);
            ctx.putImageData(data, 0, 0);
        }
        return canvas;
    }

    async function pickOtmm() {
        const picked = await open({
            title: translate("minimap.dialog.openOtmm"),
            filters: [{ name: "OTClient minimap", extensions: ["otmm"] }],
        });
        if (typeof picked !== "string") return;
        loading = true;
        try {
            const floors = await otmmInfo(picked);
            if (floors.length === 0) {
                minimap.setStatus(translate("minimap.import.emptyOtmm"), true);
                return;
            }
            const srcZ = floors.some((f) => f.floor === minimap.floor) ? minimap.floor : floors.reduce((a, b) => (b.blocks > a.blocks ? b : a)).floor;
            minimap.cancelImport();
            minimap.otmmPath = picked;
            minimap.otmmFloors = floors;
            minimap.setImportDraft({
                source: { kind: "otmm", path: picked },
                stage: "source",
                floors,
                src: null,
                srcZ,
                dest: null,
                pixels: null,
                preview: null,
            });
            minimap.showBaseTemporarily("otmm");
            minimap.setFloor(srcZ);
        } catch (e) {
            minimap.setStatus(errorMessage(e), true);
        } finally {
            loading = false;
        }
    }

    async function pickPng() {
        const g = minimap.grid;
        if (!g) return;
        const picked = await open({
            title: translate("minimap.dialog.openPng"),
            filters: [{ name: "PNG", extensions: ["png"] }],
        });
        if (typeof picked !== "string") return;
        loading = true;
        try {
            const { width, height } = await imageDimensions(picked);
            if (width > g.end_x - g.origin_x || height > g.end_y - g.origin_y) {
                minimap.setStatus(tooBig(width, height), true);
                return;
            }
            // Decoded by the backend like the commit decodes it, then the commit's colour rule.
            const png = await readImportPng(picked);
            const pixels = quantizePngPixels(png.rgba);
            const c = screenToWorld(minimap.view, minimap.viewW / 2, minimap.viewH / 2);
            const z = isEditFloor(minimap.floor) ? minimap.floor : GROUND_FLOOR;
            const pos = clampDest(g, Math.floor(c.x - png.width / 2), Math.floor(c.y - png.height / 2), png.width, png.height);
            minimap.cancelImport();
            minimap.setImportDraft({
                source: { kind: "png", path: picked },
                stage: "dest",
                floors: [],
                src: { x: 0, y: 0, w: png.width, h: png.height },
                srcZ: 0,
                dest: { ...pos, z },
                pixels,
                preview: canvasOf(pixels, png.width, png.height),
            });
            minimap.setFloor(z);
        } catch (e) {
            minimap.setStatus(errorMessage(e), true);
        } finally {
            loading = false;
        }
    }

    /** Cut the selected .otmm region (1 px per field) and go place it, at its own coordinates first. */
    async function toDestination() {
        const d = minimap.importDraft;
        const g = minimap.grid;
        if (!d?.src || !g || d.source.kind !== "otmm") return;
        const src = d.src;
        if (src.w > g.end_x - g.origin_x || src.h > g.end_y - g.origin_y) {
            minimap.setStatus(tooBig(src.w, src.h), true);
            return;
        }
        loading = true;
        try {
            const r = await renderOtmm(d.source.path, d.srcZ, OTMM_RENDER_MAX);
            const img = await decodeImage(base64Bytes(r.image_base64), "image/png");
            const s = r.scale > 0 ? r.scale : 1;
            const pixels = imagePixels(img, (src.x - r.min_x) * s, (src.y - r.min_y) * s, src.w * s, src.h * s, src.w, src.h);
            const z = isEditFloor(d.srcZ) ? d.srcZ : GROUND_FLOOR;
            const pos = clampDest(g, src.x, src.y, src.w, src.h);
            minimap.setImportDraft({ ...d, stage: "dest", pixels, preview: canvasOf(pixels, src.w, src.h), dest: { ...pos, z } });
            minimap.restoreBase();
            minimap.setFloor(z);
        } catch (e) {
            minimap.setStatus(errorMessage(e), true);
        } finally {
            loading = false;
        }
    }

    function backToSource() {
        const d = minimap.importDraft;
        if (!d || d.source.kind !== "otmm") return;
        minimap.setImportDraft({ ...d, stage: "source", dest: null, pixels: null, preview: null });
        // The .otmm layer may show another file by now: preview the source again.
        minimap.otmmPath = d.source.path;
        minimap.otmmFloors = d.floors;
        minimap.showBaseTemporarily("otmm");
        minimap.setFloor(d.srcZ);
    }

    function stage() {
        const d = minimap.importDraft;
        if (!d || !fits) return;
        const name = fileName(d.source.path);
        if (minimap.stageImport()) minimap.setStatus(translate("minimap.import.staged", { file: name }));
    }
</script>

<section class="mm-import">
    {#if !draft}
        <div class="mm-intro">
            <p class="mm-hint">{translate("minimap.import.intro")}</p>
            <InfoTip topic={translate("minimap.paint.tool.import")} text={translate("minimap.tip.import")} />
        </div>
        <div class="mm-row">
            <button class="mm-btn" onclick={pickOtmm} disabled={loading || !minimap.grid}>{translate("minimap.import.pickOtmm")}</button>
            <button class="mm-btn" onclick={pickPng} disabled={loading || !minimap.grid}>{translate("minimap.import.pickPng")}</button>
        </div>
    {:else}
        <span class="mm-file" title={draft.source.path}>{fileName(draft.source.path)}</span>
        {#if draft.stage === "source"}
            <label class="mm-label" for="mm-import-floor">{translate("minimap.import.sourceFloor")}</label>
            <select id="mm-import-floor" class="mm-select" value={draft.srcZ} onchange={(e) => minimap.setFloor(Number.parseInt(e.currentTarget.value, 10))}>
                {#each draft.floors as f (f.floor)}
                    <option value={f.floor}>{translate("minimap.import.floorOption", { floor: f.floor, blocks: f.blocks })}</option>
                {/each}
            </select>
            <p class="mm-hint">{translate("minimap.import.dragSource")}</p>
            <p class="mm-value">
                {draft.src
                    ? translate("minimap.import.rect", { x: draft.src.x, y: draft.src.y, w: draft.src.w, h: draft.src.h })
                    : translate("minimap.import.noRect")}
            </p>
            <div class="mm-row">
                <button class="mm-btn primary" onclick={toDestination} disabled={!draft.src || loading}>{translate("minimap.import.next")}</button>
                <button class="mm-btn" onclick={() => minimap.cancelImport()}>{translate("modal.btn.cancel")}</button>
            </div>
        {:else}
            {#if draft.src}
                <p class="mm-value">{translate("minimap.import.size", { w: draft.src.w, h: draft.src.h })}</p>
            {/if}
            <p class="mm-hint">{translate("minimap.import.dragDest")}</p>
            {#if draft.dest}
                <p class="mm-value">{translate("minimap.hover.position", { x: draft.dest.x, y: draft.dest.y, z: draft.dest.z })}</p>
            {/if}
            {#if !fits}<p class="mm-warn">{gridText}</p>{/if}
            {#if draft.source.kind === "png"}<p class="mm-hint">{translate("minimap.import.pngPreview")}</p>{/if}
            {#if allVoid}<p class="mm-warn">{translate("minimap.import.allVoid")}</p>{/if}
            <div class="mm-row">
                {#if draft.source.kind === "otmm"}
                    <button class="mm-btn" onclick={backToSource} disabled={loading}>{translate("minimap.import.back")}</button>
                {/if}
                <button class="mm-btn primary" onclick={stage} disabled={!fits || loading}>{translate("minimap.import.stage")}</button>
                <button class="mm-btn" onclick={() => minimap.cancelImport()}>{translate("modal.btn.cancel")}</button>
            </div>
        {/if}
    {/if}
    {#if loading}<p class="mm-hint">{translate("minimap.status.renderingFloor")}</p>{/if}
</section>

<style>
    .mm-import {
        display: flex;
        flex-direction: column;
        gap: 0.4rem;
    }
    .mm-row {
        display: flex;
        flex-wrap: wrap;
        gap: 0.3rem;
    }
    .mm-intro {
        display: flex;
        align-items: flex-start;
        gap: 0.4rem;
    }
    .mm-btn,
    .mm-select {
        background: var(--gradient-card);
        border: 1px solid var(--border-color);
        color: var(--text-primary);
        border-radius: var(--radius-md);
        padding: 0.3rem 0.55rem;
        cursor: pointer;
        font-size: 0.8rem;
    }
    .mm-btn.primary:not(:disabled) {
        border-color: var(--primary-accent);
        background: var(--primary-accent);
        color: #fff;
    }
    .mm-btn:disabled {
        opacity: 0.5;
        cursor: default;
    }
    .mm-label {
        font-size: 0.72rem;
        color: var(--text-secondary);
        text-transform: uppercase;
    }
    .mm-file {
        font-weight: 600;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .mm-hint,
    .mm-value,
    .mm-warn {
        margin: 0;
        font-size: 0.75rem;
    }
    .mm-hint {
        color: var(--text-muted);
    }
    .mm-value {
        font-variant-numeric: tabular-nums;
    }
    .mm-warn {
        color: #f0b429;
    }
</style>
