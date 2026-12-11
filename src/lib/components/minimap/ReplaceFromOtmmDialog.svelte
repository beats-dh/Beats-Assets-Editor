<script lang="ts">
    // Replace mode: rebuild the client's whole Cyclopedia map (Map + Surface,
    // floors 0-7) from an OTClient .otmm. Pick the file → keep or clear the
    // areas / NPCs → preview it on the map (the .otmm is the base layer, the
    // official grid it is cropped to is outlined) → confirm → progress → the
    // new map is loaded.
    import { open } from "@tauri-apps/plugin-dialog";
    import InfoTip from "./InfoTip.svelte";
    import { MAX_EDIT_FLOOR } from "./mapEdits";
    import { minimap, progressText } from "../../../stores/minimapState.svelte";
    import {
        clientFile,
        confirmLines,
        errorMessage,
        fileName,
        MAP_BACKUP_DIR,
        otmmInfo,
        parentDir,
        type CommitResult,
        type OtmmFloorInfo,
    } from "../../../services/minimapService";
    import { translate } from "../../../i18n";

    let path = $state<string | null>(null);
    let floors = $state.raw<OtmmFloorInfo[]>([]);
    let keep = $state(true);
    let loading = $state(false);
    let result = $state.raw<CommitResult | null>(null);
    let error = $state("");

    let mapFloors = $derived(floors.filter((f) => f.floor <= MAX_EDIT_FLOOR));
    let running = $derived(minimap.busy === "replace");
    let subareaMasks = $derived(minimap.mapdat?.subareas.length ?? 0);

    async function pick() {
        const picked = await open({
            title: translate("minimap.dialog.openOtmm"),
            filters: [{ name: "OTClient minimap", extensions: ["otmm"] }],
        });
        if (typeof picked !== "string") return;
        loading = true;
        error = "";
        result = null;
        try {
            const info = await otmmInfo(picked);
            path = picked;
            floors = info;
            minimap.otmmPath = picked;
            minimap.otmmFloors = info;
            minimap.showBaseTemporarily("otmm");
            minimap.needsFit = true;
            const onMap = info.filter((f) => f.floor <= MAX_EDIT_FLOOR);
            if (onMap.length > 0 && !onMap.some((f) => f.floor === minimap.floor)) {
                minimap.setFloor(onMap.reduce((a, b) => (b.blocks > a.blocks ? b : a)).floor);
            }
        } catch (e) {
            error = errorMessage(e);
        } finally {
            loading = false;
        }
    }

    async function replace() {
        const md = minimap.mapdat;
        const file = path;
        if (!md || !file || running) return;
        const g = md.grid;
        const lines = [
            translate("minimap.replace.confirm.tiles", {
                file: fileName(file),
                floors: mapFloors.map((f) => f.floor).join(", "),
                x0: g.origin_x,
                x1: g.end_x - 1,
                y0: g.origin_y,
                y1: g.end_y - 1,
            }),
            translate("minimap.replace.confirm.files", { path: parentDir(md.map_path) }),
            keep
                ? translate("minimap.replace.confirm.keep", { areas: md.areas.length, npcs: md.npcs.length, masks: subareaMasks })
                : translate("minimap.replace.confirm.clear", { areas: md.areas.length, npcs: md.npcs.length, masks: subareaMasks }),
            translate("minimap.mapSave.backup", { path: clientFile(minimap.tibiaPath, MAP_BACKUP_DIR, "replace-…"), map: md.map_file }),
        ];
        const pending = minimap.mapPendingCount;
        if (pending > 0) lines.push(translate("minimap.replace.confirm.pending", { count: pending }));
        lines.push(translate("minimap.save.clientClosed"), translate("minimap.replace.confirm.time"));
        if (!(await confirmLines(lines, translate("minimap.replace.title"), translate("minimap.replace.run")))) return;
        error = "";
        result = null;
        try {
            result = await minimap.replaceMap(file, keep);
            minimap.setStatus(translate("minimap.mapSave.done", { map: result.new_map_file, backup: result.backup_dir }));
            path = null;
            floors = [];
            minimap.restoreBase();
        } catch (e) {
            error = errorMessage(e); // verbatim (client running, stale, …)
            minimap.setStatus(error, true);
        }
    }
</script>

<aside class="mm-replace mm-mode-panel">
    <header class="mm-panel-head">
        <h3>{translate("minimap.replace.title")}</h3>
        <p class="mm-hint">{translate("minimap.replace.intro")}</p>
    </header>

    <div class="mm-panel-body">
        {#if !minimap.mapdat}
            <p class="mm-warn">{translate("minimap.paint.noMap")}</p>
        {:else}
            <section>
                <span class="mm-label">{translate("minimap.replace.step.file")}</span>
                <button class="mm-btn" onclick={pick} disabled={loading || running}>{translate("minimap.btn.openOtmm")}</button>
                {#if path}
                    <span class="mm-file" title={path}>{fileName(path)}</span>
                    {#if mapFloors.length === 0}
                        <p class="mm-warn">{translate("minimap.replace.noFloors")}</p>
                    {:else}
                        <ul class="mm-floors">
                            {#each mapFloors as f (f.floor)}
                                <li>
                                    <button class="mm-link" class:active={f.floor === minimap.floor} onclick={() => minimap.setFloor(f.floor)}
                                        >{translate("minimap.import.floorOption", { floor: f.floor, blocks: f.blocks })}</button
                                    >
                                </li>
                            {/each}
                        </ul>
                        <p class="mm-hint">{translate("minimap.replace.previewHint")}</p>
                    {/if}
                {/if}
            </section>

            <section>
                <span class="mm-label">
                    {translate("minimap.replace.step.areas")}
                    <InfoTip id="mm-tip-replace" topic={translate("minimap.replace.title")} text={translate("minimap.tip.replace")} />
                </span>
                <label class="mm-check">
                    <input type="radio" name="mm-replace-keep" checked={keep} onchange={() => (keep = true)} disabled={running} aria-describedby="mm-tip-replace" />
                    <span>{translate("minimap.replace.keep")}</span>
                </label>
                <label class="mm-check">
                    <input type="radio" name="mm-replace-keep" checked={!keep} onchange={() => (keep = false)} disabled={running} aria-describedby="mm-tip-replace" />
                    <span>{translate("minimap.replace.clear")}</span>
                </label>
            </section>

            <section>
                <button class="mm-btn primary" onclick={replace} disabled={!path || mapFloors.length === 0 || running || minimap.busy !== ""}
                    >{translate("minimap.replace.run")}</button
                >
                {#if running}
                    <p class="mm-progress">{progressText(minimap.progress)}</p>
                    {#if minimap.progress && minimap.progress.total > 0}
                        <progress max={minimap.progress.total} value={minimap.progress.done}></progress>
                    {/if}
                {/if}
                {#if error}<p class="mm-error">{error}</p>{/if}
                {#if result}
                    <p class="mm-ok">{translate("minimap.replace.done", { map: result.new_map_file, written: result.written.length, dropped: result.dropped.length })}</p>
                    <p class="mm-hint" title={result.backup_dir}>{translate("minimap.replace.backupAt", { path: result.backup_dir })}</p>
                {/if}
            </section>
        {/if}
    </div>
</aside>

<style>
    section {
        display: flex;
        flex-direction: column;
        align-items: flex-start;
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
    .mm-btn {
        background: var(--gradient-card);
        border: 1px solid var(--border-color);
        color: var(--text-primary);
        border-radius: var(--radius-md);
        padding: 0.35rem 0.7rem;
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
    .mm-file {
        max-width: 100%;
        font-weight: 600;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .mm-floors {
        margin: 0;
        padding: 0;
        list-style: none;
    }
    .mm-link {
        background: none;
        border: none;
        padding: 0.1rem 0;
        color: var(--primary-accent);
        cursor: pointer;
        font-size: 0.8rem;
    }
    .mm-link.active {
        font-weight: 700;
    }
    .mm-check {
        display: flex;
        align-items: center;
        gap: 0.4rem;
        cursor: pointer;
    }
    .mm-hint,
    .mm-warn,
    .mm-error,
    .mm-ok,
    .mm-progress {
        margin: 0;
        font-size: 0.75rem;
        word-break: break-word;
    }
    .mm-hint {
        color: var(--text-muted);
    }
    .mm-warn {
        color: #f0b429;
    }
    .mm-error {
        color: #e74c3c;
    }
    .mm-ok {
        color: #2ecc71;
    }
    progress {
        width: 100%;
    }
</style>
