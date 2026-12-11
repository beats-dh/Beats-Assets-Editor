<script lang="ts">
    // Map backups (`<client>/canary-studio-backups/`): every map write leaves
    // one; Restore makes its map active again (the map then reloads).
    import InfoTip from "./InfoTip.svelte";
    import { minimap } from "../../../stores/minimapState.svelte";
    import { confirmLines, errorMessage, listMapBackups, type BackupInfo } from "../../../services/minimapService";
    import { translate, type TranslationKey } from "../../../i18n";

    const KIND_KEYS: Record<string, TranslationKey> = {
        edit: "minimap.backups.kind.edit",
        replace: "minimap.backups.kind.replace",
        gate: "minimap.backups.kind.gate",
    };

    let backups = $state.raw<BackupInfo[]>([]);
    let loading = $state(false);
    let error = $state("");

    async function load(path: string) {
        loading = true;
        error = "";
        try {
            backups = await listMapBackups(path);
        } catch (e) {
            backups = [];
            error = errorMessage(e);
        } finally {
            loading = false;
        }
    }

    // Reload after every map write (and when the client changes).
    $effect(() => {
        void minimap.backupsVersion;
        const path = minimap.tibiaPath;
        if (path) void load(path);
    });

    const kindLabel = (kind: string) => (KIND_KEYS[kind] ? translate(KIND_KEYS[kind]) : kind);
    const when = (created: number) => (created > 0 ? new Date(created * 1000).toLocaleString() : "—");

    async function restore(b: BackupInfo) {
        const lines = [translate("minimap.backups.restore.what", { name: b.name, map: b.old_map ?? "—" })];
        const pending = minimap.mapPendingCount;
        if (pending > 0) lines.push(translate("minimap.replace.confirm.pending", { count: pending }));
        lines.push(translate("minimap.save.clientClosed"));
        if (!(await confirmLines(lines, translate("minimap.backups.restore.title"), translate("minimap.backups.restore.confirm")))) return;
        try {
            const restored = await minimap.restoreBackup(b.name);
            minimap.setStatus(translate("minimap.backups.restore.done", { map: restored }));
        } catch (e) {
            minimap.setStatus(errorMessage(e), true); // verbatim (client running, missing subarea file, …)
        }
    }
</script>

<section class="mm-backups">
    <div class="mm-head">
        <h3>
            {translate("minimap.backups.title")}
            <InfoTip topic={translate("minimap.backups.title")} text={translate("minimap.tip.backups")} />
        </h3>
        <button class="mm-link" onclick={() => void load(minimap.tibiaPath)} disabled={loading}>{translate("minimap.btn.reload")}</button>
    </div>
    {#if error}
        <p class="mm-error">{error}</p>
    {:else if backups.length === 0}
        <p class="mm-hint">{loading ? "…" : translate("minimap.backups.empty")}</p>
    {:else}
        <ul>
            {#each backups as b (b.name)}
                {@const current = b.old_map !== null && b.old_map === minimap.mapdat?.map_file}
                <li title={b.name}>
                    <div class="mm-line">
                        <span class="mm-kind">{kindLabel(b.kind)}</span>
                        <span class="mm-when">{when(b.created)}</span>
                    </div>
                    <div class="mm-line">
                        <span class="mm-map" title={b.old_map ?? ""}>{b.old_map ?? "—"}</span>
                        <button class="mm-btn" onclick={() => restore(b)} disabled={minimap.busy !== "" || current}
                            >{current ? translate("minimap.backups.active") : translate("minimap.backups.restore.confirm")}</button
                        >
                    </div>
                </li>
            {/each}
        </ul>
    {/if}
</section>

<style>
    .mm-backups {
        display: flex;
        flex-direction: column;
        gap: 0.35rem;
    }
    .mm-head {
        display: flex;
        align-items: baseline;
        justify-content: space-between;
    }
    h3 {
        display: flex;
        align-items: center;
        gap: 0.4rem;
        margin: 0;
        font-size: 0.75rem;
        text-transform: uppercase;
        letter-spacing: 0.04em;
        color: var(--text-secondary);
    }
    ul {
        margin: 0;
        padding: 0;
        list-style: none;
        display: flex;
        flex-direction: column;
        gap: 0.4rem;
        max-height: 14rem;
        overflow-y: auto;
    }
    li {
        padding: 0.3rem 0.4rem;
        border: 1px solid var(--border-color);
        border-radius: var(--radius-md);
        background: var(--bg-primary);
        font-size: 0.75rem;
    }
    .mm-line {
        display: flex;
        align-items: center;
        justify-content: space-between;
        gap: 0.4rem;
    }
    .mm-kind {
        font-weight: 600;
    }
    .mm-when,
    .mm-map {
        color: var(--text-muted);
        font-variant-numeric: tabular-nums;
    }
    .mm-map {
        min-width: 0;
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .mm-btn {
        flex-shrink: 0;
        background: var(--gradient-card);
        border: 1px solid var(--border-color);
        color: var(--text-primary);
        border-radius: var(--radius-md);
        padding: 0.2rem 0.5rem;
        cursor: pointer;
        font-size: 0.75rem;
    }
    .mm-btn:disabled {
        opacity: 0.5;
        cursor: default;
    }
    .mm-link {
        background: none;
        border: none;
        padding: 0;
        color: var(--primary-accent);
        cursor: pointer;
        font-size: 0.75rem;
    }
    .mm-hint,
    .mm-error {
        margin: 0;
        font-size: 0.75rem;
    }
    .mm-hint {
        color: var(--text-muted);
    }
    .mm-error {
        color: #e74c3c;
        word-break: break-word;
    }
</style>
