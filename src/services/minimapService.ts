// Typed backend calls for the Cyclopedia map screen (minimap feature).

import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { COMMANDS } from '../commands';
import { translate } from '../i18n';
import { appState } from '../stores/appState.svelte';
import { openConfirmModal } from '../stores/confirmState.svelte';
import { invoke } from '../utils/invoke';

/** Marker as stored in `minimap/minimapmarkers.bin`; every field round-trips. */
export interface MarkerDto {
    x: number;
    y: number;
    z: number;
    type: number;
    description: string;
    unknown_4: number;
    /** Base64 of fields unknown to minimap.proto (absent when none). */
    extra?: string;
}

export interface WorldPos {
    x: number;
    y: number;
    z: number;
}

export type TileKind = 'minimap' | 'satellite' | 'subarea';

/** One minimap/satellite tile referenced by map.dat (world top-left, one floor). */
export interface MapTileDto {
    kind: TileKind;
    /** File-name scale (16, 32, 64): 32 / scale pixels per field. */
    scale: number;
    x: number;
    y: number;
    z: number;
    fields_w: number;
    fields_h: number;
    file_name: string;
    path: string;
    exists: boolean;
}

/** Subarea white-pixel mask (1 px per field, floor 7). */
export interface SubareaDto {
    area_id: number;
    x: number;
    y: number;
    z: number;
    fields_w: number;
    fields_h: number;
    file_name: string;
    path: string;
    exists: boolean;
}

export interface AreaDto {
    area_id: number;
    name: string;
    area_type: 'none' | 'area' | 'subarea';
    subarea_ids: number[];
    label: WorldPos | null;
    reject_donations: boolean | null;
    alias: string | null;
}

export interface NpcDto {
    index: number;
    name: string;
    x: number;
    y: number;
    z: number;
    subarea_id: number | null;
}

export interface MapDatSummary {
    map_file: string;
    map_path: string;
    bounds: { top_left: WorldPos | null; bottom_right: WorldPos | null };
    /** Official tile grid: edits are accepted for fields in [origin, end) on floors 0-7. */
    grid: { origin_x: number; origin_y: number; end_x: number; end_y: number };
    tiles: MapTileDto[];
    subareas: SubareaDto[];
    areas: AreaDto[];
    npcs: NpcDto[];
}

/** Player's explored chunk `minimap/Minimap_Color_<x>_<y>_<z>.png` (256x256 fields). */
export interface ExploredChunk {
    x: number;
    y: number;
    z: number;
    path: string;
}

export interface OtmmFloorInfo {
    floor: number;
    blocks: number;
    min_x: number;
    min_y: number;
    width: number;
    height: number;
}

export interface OtmmRender {
    image_base64: string;
    width: number;
    height: number;
    min_x: number;
    min_y: number;
    scale: number;
}

export interface SaveMarkersResult {
    path: string;
    backup_path: string | null;
}

/**
 * One minimap field colour: `argb` = 0xAARRGGBB, alpha 0 = void (anything else is written opaque).
 * Signed values from JS bit operations (`(0xff << 24) | rgb`) are accepted: `commitMapEdits` normalises them to u32.
 */
export interface FieldEdit {
    x: number;
    y: number;
    argb: number;
}

/** Source rectangle of a region import: `.otmm` world fields of floor `z`, or PNG pixels (1 px = 1 field). */
export interface SourceRect {
    x: number;
    y: number;
    z?: number;
    w: number;
    h: number;
}

/** A pending Cyclopedia map edit; ops apply in order (later ops win). Floors 0-7 only. */
export type EditOp =
    | { kind: 'fields'; z: number; edits: FieldEdit[] }
    | { kind: 'import'; source: { kind: 'otmm' | 'png'; path: string }; src: SourceRect; dest: WorldPos };

export interface CommitRequest {
    /** map.dat the edits were made against (the backend refuses with `stale:` when it changed). */
    base_map_file: string;
    ops: EditOp[];
    /** Full replacement of the areas (omit = unchanged). */
    areas?: AreaDto[];
    /** Full replacement of the NPCs (omit = unchanged; `index` is ignored). */
    npcs?: NpcDto[];
}

export interface CommitResult {
    new_map_file: string;
    written: string[];
    replaced: { old: string; new: string }[];
    dropped: string[];
    backup_dir: string;
}

/** Payload of `MINIMAP_COMMIT_PROGRESS_EVENT`. */
export interface CommitProgress {
    stage: 'load' | 'apply' | 'derive' | 'encode' | 'commit';
    done: number;
    total: number;
}

/** Event emitted while a commit / replace runs. */
export const MINIMAP_COMMIT_PROGRESS_EVENT = 'minimap://commit-progress';

/** A map backup in `<client>/canary-studio-backups/`. */
export interface BackupInfo {
    name: string;
    kind: string;
    /** Unix seconds. */
    created: number;
    old_map: string | null;
    new_map: string | null;
    files: string[];
}

/** `minimap_list_tiles` row (tile-name units: x, y = field / 32). */
interface LegacyTile {
    kind: TileKind;
    scale: number;
    x: number;
    y: number;
    floor: number;
    path: string;
}

/** Side of a full tile BMP in pixels. */
const TILE_PX = 512;

/** Last component of a Windows or POSIX path. */
export function fileName(path: string): string {
    return path.split(/[\\/]/).pop() ?? path;
}

/** Backend error text, verbatim. */
export function errorMessage(e: unknown): string {
    return e instanceof Error ? e.message : String(e);
}

/** The active client folder (selected in the launcher, else the backend's). */
export async function resolveClientPath(): Promise<string> {
    if (appState.tibiaPath) return appState.tibiaPath;
    try {
        return await invoke<string>(COMMANDS.GET_TIBIA_BASE_PATH);
    } catch {
        return '';
    }
}

export function loadMapDat(tibiaPath: string): Promise<MapDatSummary> {
    return invoke<MapDatSummary>(COMMANDS.MINIMAP_LOAD_MAPDAT, { tibiaPath });
}

/**
 * Minimap tiles without a map.dat (no catalog `map` entry): file-name scan.
 * Sizes are the full tile; edge tiles are drawn at their natural size.
 */
export async function listTilesWithoutMapDat(tibiaPath: string): Promise<MapTileDto[]> {
    const rows = await invoke<LegacyTile[]>(COMMANDS.MINIMAP_LIST_TILES, { tibiaPath });
    return rows.map((t) => {
        const fields = (TILE_PX * t.scale) / 32;
        return {
            kind: t.kind,
            scale: t.scale,
            x: t.x * 32,
            y: t.y * 32,
            z: t.floor,
            fields_w: fields,
            fields_h: fields,
            file_name: fileName(t.path),
            path: t.path,
            exists: true,
        };
    });
}

/** Decompressed BMP of a `.bmp.lzma` asset (tile or subarea mask). */
export function getTileBmp(path: string): Promise<ArrayBuffer> {
    return invoke<ArrayBuffer>(COMMANDS.MINIMAP_GET_TILE, { path });
}

export function listExplored(tibiaPath: string): Promise<ExploredChunk[]> {
    return invoke<ExploredChunk[]>(COMMANDS.MINIMAP_LIST_EXPLORED, { tibiaPath });
}

/** Raw bytes of a file inside the client folder (explored PNGs). */
export function readClientFile(tibiaPath: string, path: string): Promise<ArrayBuffer> {
    return invoke<ArrayBuffer>(COMMANDS.MINIMAP_READ_FILE, { tibiaPath, path });
}

/** The client's markers (empty when it has no minimapmarkers.bin yet). */
export function loadClientMarkers(tibiaPath: string): Promise<MarkerDto[]> {
    return invoke<MarkerDto[]>(COMMANDS.MINIMAP_LOAD_MARKERS_AUTO, { tibiaPath });
}

/** Markers of any minimapmarkers.bin (viewing a backup or another profile). */
export function loadMarkerFile(path: string): Promise<MarkerDto[]> {
    return invoke<MarkerDto[]>(COMMANDS.MINIMAP_LOAD_MARKERS, { path });
}

/** Write `minimap/minimapmarkers.bin` (refused while the client runs). */
export function saveClientMarkers(tibiaPath: string, markers: MarkerDto[]): Promise<SaveMarkersResult> {
    return invoke<SaveMarkersResult>(COMMANDS.MINIMAP_SAVE_MARKERS, { tibiaPath, markers });
}

/** PNG strip of the marker icons (cell i = marker type i). */
export function loadMarkerIcons(tibiaPath: string): Promise<ArrayBuffer> {
    return invoke<ArrayBuffer>(COMMANDS.MINIMAP_MARKER_ICONS, { tibiaPath });
}

export function otmmInfo(path: string): Promise<OtmmFloorInfo[]> {
    return invoke<OtmmFloorInfo[]>(COMMANDS.MINIMAP_OTMM_INFO, { path });
}

export function renderOtmm(path: string, floor: number, maxDim: number): Promise<OtmmRender> {
    return invoke<OtmmRender>(COMMANDS.MINIMAP_RENDER_OTMM, { path, floor, maxDim });
}

/** Write pending map edits into the client (new tiles + map.dat, backup, catalog). Refused while the client runs. */
export function commitMapEdits(tibiaPath: string, request: CommitRequest): Promise<CommitResult> {
    // The backend reads argb as u32; `>>> 0` turns a negative 32-bit value into it.
    const ops = request.ops.map((op): EditOp =>
        op.kind === 'fields' ? { ...op, edits: op.edits.map((e) => ({ ...e, argb: e.argb >>> 0 })) } : op,
    );
    return invoke<CommitResult>(COMMANDS.MINIMAP_COMMIT_EDITS, { tibiaPath, request: { ...request, ops } });
}

/** Rebuild the whole Cyclopedia map (floors 0-7) from an `.otmm`; areas/NPCs kept or cleared. */
export function replaceMapFromOtmm(tibiaPath: string, otmmPath: string, keepAreasNpcs: boolean): Promise<CommitResult> {
    return invoke<CommitResult>(COMMANDS.MINIMAP_REPLACE_FROM_OTMM, {
        tibiaPath,
        request: { otmm_path: otmmPath, keep_areas_npcs: keepAreasNpcs },
    });
}

/** Restorable map backups, newest first. */
export function listMapBackups(tibiaPath: string): Promise<BackupInfo[]> {
    return invoke<BackupInfo[]>(COMMANDS.MINIMAP_LIST_BACKUPS, { tibiaPath });
}

/** Make a backup's map active again; resolves to the restored map file name. */
export function restoreMapBackup(tibiaPath: string, name: string): Promise<string> {
    return invoke<string>(COMMANDS.MINIMAP_RESTORE_BACKUP, { tibiaPath, name });
}

/** Subscribe to commit / replace progress; resolves to the unsubscribe function. */
export function onCommitProgress(handler: (progress: CommitProgress) => void): Promise<UnlistenFn> {
    return listen<CommitProgress>(MINIMAP_COMMIT_PROGRESS_EVENT, (event) => handler(event.payload));
}

/** Decoded RGBA8 pixels (rows top to bottom). */
export interface RgbaPixels {
    width: number;
    height: number;
    rgba: Uint8ClampedArray;
}

/**
 * Pixels of a region-import PNG, decoded by the backend exactly like the
 * commit decodes them (no browser colour management or premultiplied canvas
 * round trip). Only `.png` files up to 64 MB and the grid's size.
 */
export async function readImportPng(path: string): Promise<RgbaPixels> {
    const buf = await invoke<ArrayBuffer>(COMMANDS.MINIMAP_READ_IMAGE, { path });
    const head = buf.byteLength >= 8 ? new DataView(buf, 0, 8) : null;
    const width = head?.getUint32(0, true) ?? 0;
    const height = head?.getUint32(4, true) ?? 0;
    if (!head || buf.byteLength !== 8 + width * height * 4) throw new Error(`Invalid image data for ${fileName(path)}`);
    return { width, height, rgba: new Uint8ClampedArray(buf, 8) };
}

/** Pixel size of an image file (reads its header only). */
export function imageDimensions(path: string): Promise<{ width: number; height: number }> {
    return invoke<{ width: number; height: number }>(COMMANDS.GET_IMAGE_DIMENSIONS, { filePath: path });
}

/** Whether a keyboard event comes from a text field (shortcuts stay off there). */
export function isTextInput(target: EventTarget | null): boolean {
    return target instanceof HTMLElement && (target.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName));
}

/** Text made safe for the confirm modal (its message is HTML). */
export function escapeHtml(text: string): string {
    const entities: Record<string, string> = { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' };
    return text.replace(/[&<>"]/g, (c) => entities[c]);
}

/** Confirm modal with one escaped paragraph per line; resolves to the user's choice. */
export function confirmLines(lines: readonly string[], title: string, confirmLabel: string): Promise<boolean> {
    return openConfirmModal(lines.map((l) => `<p>${escapeHtml(l)}</p>`).join(''), title, confirmLabel, translate('modal.btn.cancel'));
}

/** RGBA of the region (sx, sy, sw, sh) of an image, drawn at `w` x `h` without smoothing. */
export function imagePixels(img: CanvasImageSource, sx: number, sy: number, sw: number, sh: number, w: number, h: number): Uint8ClampedArray {
    const canvas = document.createElement('canvas');
    canvas.width = w;
    canvas.height = h;
    const ctx = canvas.getContext('2d', { willReadFrequently: true });
    if (!ctx) throw new Error('2D canvas unavailable');
    ctx.imageSmoothingEnabled = false;
    ctx.drawImage(img, sx, sy, sw, sh, 0, 0, w, h);
    return ctx.getImageData(0, 0, w, h).data;
}

/** Decode image bytes (BMP / PNG) into a loaded `<img>`. */
export async function decodeImage(bytes: ArrayBuffer, type: string): Promise<HTMLImageElement> {
    const url = URL.createObjectURL(new Blob([bytes], { type }));
    try {
        const img = new Image();
        await new Promise<void>((resolve, reject) => {
            img.onload = () => resolve();
            img.onerror = () => reject(new Error(`${type} decode failed`));
            img.src = url;
        });
        return img;
    } finally {
        URL.revokeObjectURL(url);
    }
}

/** `<client>/<parts...>` with the client path's own separator. */
export function clientFile(tibiaPath: string, ...parts: string[]): string {
    const sep = tibiaPath.includes('\\') ? '\\' : '/';
    const base = tibiaPath.replace(/[\\/]+$/, '');
    return [base, ...parts].join(sep);
}

/** `<client>/minimap/<name>`. */
export function clientMinimapFile(tibiaPath: string, name: string): string {
    return clientFile(tibiaPath, 'minimap', name);
}

/** Folder of the client's map backups (`<client>/canary-studio-backups`). */
export const MAP_BACKUP_DIR = 'canary-studio-backups';

/** Folder holding a file path (its parent, without the trailing separator). */
export function parentDir(path: string): string {
    return path.replace(/[\\/][^\\/]*$/, '');
}
