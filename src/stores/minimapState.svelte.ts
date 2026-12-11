// Cyclopedia map screen state (Svelte 5 runes): floor, layers, view, data,
// markers and the staged (unsaved) marker edits, plus the staged map edits
// (paint strokes, region imports, areas, NPCs) and the map write pipeline
// (commit / replace / restore).

import {
    buildLabels,
    centerTransform,
    clampFloor,
    effectiveBaseLayer,
    fitTransform,
    GROUND_FLOOR,
    isAboveGround,
    layerTileKind,
    MARKER_TYPE_COUNT,
    pickScale,
    surfaceShift,
    zoneExtent,
    zoneFocusView,
    zoomAround,
    type BaseLayer,
    type FieldPos,
    type ViewTransform,
    type WorldRect,
} from '../lib/components/minimap/minimapMath';
import {
    argbOf,
    argbOfPixel,
    buildOps,
    EMPTY_HISTORY,
    fillRect,
    intersectRect,
    gridRect,
    isEditFloor,
    MAX_RECT_FIELDS,
    pendingColorAt,
    pushEdit,
    rectFromCorners,
    redoEdit,
    stampLine,
    undoEdit,
    VOID_ARGB,
    type EditHistory,
    type GridBounds,
    type StrokeEntry,
} from '../lib/components/minimap/mapEdits';
import { PaintLayer } from '../lib/components/minimap/paintLayer';
import {
    commitMapEdits,
    decodeImage,
    errorMessage,
    getTileBmp,
    imagePixels,
    listTilesWithoutMapDat,
    loadClientMarkers,
    loadMapDat,
    loadMarkerFile,
    onCommitProgress,
    replaceMapFromOtmm,
    restoreMapBackup,
    saveClientMarkers,
    type AreaDto,
    type CommitProgress,
    type CommitRequest,
    type CommitResult,
    type ExploredChunk,
    type MapDatSummary,
    type MapTileDto,
    type MarkerDto,
    type NpcDto,
    type OtmmFloorInfo,
    type SaveMarkersResult,
    type WorldPos,
} from '../services/minimapService';
import { translate, type TranslationKey } from '../i18n';

export type EditorMode = 'view' | 'markers' | 'paint' | 'areas' | 'replace';
/** `auto` = client rule (zoom driven); a number = forced file-name scale. */
export type ScaleChoice = 'auto' | number;
export type PaintTool = 'brush' | 'eraser' | 'picker' | 'rect' | 'import';
/** A map write in progress. */
export type MapWrite = '' | 'commit' | 'replace' | 'restore';
/** Right panel tab outside Areas & NPCs: the mode's own panel or the areas list. */
export type RightTab = 'mode' | 'areas';

/** A marker plus a session-only id (selection / staging); `id` is never saved. */
export interface EditableMarker extends MarkerDto {
    id: number;
}

/** A map.dat NPC plus a session-only id (its load index, or a new one). */
export interface EditableNpc extends NpcDto {
    id: number;
}

export interface OverlayToggles {
    markers: boolean;
    /** Areas group: area / subarea names. */
    labels: boolean;
    /** Areas group: every subarea mask filled with its area's tint. */
    zones: boolean;
    npcs: boolean;
}

/** What is under the cursor (world field of the viewed floor). */
export interface HoverInfo {
    x: number;
    y: number;
    z: number;
    /** "Area › Subarea" when over a zone (floors 0-7). */
    area: string | null;
}

/** The area picked in the Areas list / areas editor: its subarea masks and their floor-7 extent. */
export interface SelectedZone {
    id: number;
    /** Subareas whose masks make up the zone (an AREA: its subareas; else itself). */
    ids: number[];
    extent: WorldRect | null;
}

/** Rectangle fill being dragged on floor `z` (corner fields, both included). */
export interface RectDraft {
    z: number;
    a: FieldPos;
    b: FieldPos;
}

/** A region import being set up (Paint mode, Import tool). */
export interface ImportDraft {
    source: { kind: 'otmm' | 'png'; path: string };
    /** `source`: selecting the region on the .otmm preview; `dest`: placing it on the map. */
    stage: 'source' | 'dest';
    /** .otmm floors with data. */
    floors: OtmmFloorInfo[];
    /** Source region: .otmm world fields of `srcZ`, or the whole PNG (pixels). */
    src: WorldRect | null;
    srcZ: number;
    /** Destination top-left (floor 0-7). */
    dest: WorldPos | null;
    /** RGBA of the source region as the commit writes it (alpha 0 = void); null until an .otmm region is cut. */
    pixels: Uint8ClampedArray | null;
    /** The same region as a 1 px per field canvas (drawn at the destination). */
    preview: HTMLCanvasElement | null;
}

export const MAX_ZOOM = 16; // screen px per map field
export const ZOOM_STEP = Math.SQRT2; // toolbar buttons: two clicks = 2x
const FIT_MARGIN = 0.95;
/** Decoded minimap-32 tiles kept for the eyedropper. */
const PICK_CACHE = 4;
/** Default brush colour: a web-safe green. */
const DEFAULT_PAINT_RGB = 0x00cc00;

const PROGRESS_KEYS: Record<CommitProgress['stage'], TranslationKey> = {
    load: 'minimap.progress.load',
    apply: 'minimap.progress.apply',
    derive: 'minimap.progress.derive',
    encode: 'minimap.progress.encode',
    commit: 'minimap.progress.commit',
};

/** "Encoding tiles 12/40"-style text of a map write's progress ("Working…" before the first event). */
export function progressText(p: CommitProgress | null): string {
    if (!p) return translate('minimap.progress.start');
    return translate(PROGRESS_KEYS[p.stage] ?? 'minimap.progress.start', { done: p.done, total: p.total });
}

/** Identity of a marker's saved content (order-independent dirty check). */
function markerKey(m: MarkerDto): string {
    return `${m.x},${m.y},${m.z},${m.type},${m.unknown_4},${m.extra ?? ''}\u0000${m.description}`;
}

const areaKey = (a: AreaDto): string => JSON.stringify(a);
const npcKey = (n: NpcDto): string => `${n.x},${n.y},${n.z},${n.subarea_id ?? ''}\u0000${n.name}`;

/** Entries whose key differs from the baseline, plus baseline ids no longer present. */
function countChanges<T extends { id: number }>(items: readonly T[], baseline: ReadonlyMap<number, string>, key: (item: T) => string): number {
    let changed = 0;
    const present = new Set<number>();
    for (const item of items) {
        present.add(item.id);
        if (baseline.get(item.id) !== key(item)) changed++;
    }
    for (const id of baseline.keys()) if (!present.has(id)) changed++;
    return changed;
}

class MinimapStore {
    tibiaPath = $state('');
    mode = $state<EditorMode>('view');
    floor = $state(GROUND_FLOOR);
    base = $state<BaseLayer>('map');
    scale = $state<ScaleChoice>('auto');
    overlays = $state<OverlayToggles>({ markers: true, labels: true, zones: false, npcs: false });
    /** Marker type filter (index = type), like the Cyclopedia's marker checkboxes. */
    markerTypes = $state<boolean[]>(Array.from({ length: MARKER_TYPE_COUNT }, () => true));
    leftOpen = $state(true);
    rightOpen = $state(true);
    rightTab = $state<RightTab>('mode');
    status = $state('');
    statusIsError = $state(false);

    // ---- view (screen = world * zoom + pan) ----
    zoom = $state(1);
    panX = $state(0);
    panY = $state(0);
    viewW = $state(0);
    viewH = $state(0);
    /** What Fit frames (set by the viewport for the active layer). */
    fitExtent = $state.raw<WorldRect | null>(null);
    /** Fit once the extent and viewport size are known (first open / new .otmm). */
    needsFit = $state(true);

    // ---- data ----
    mapdat = $state.raw<MapDatSummary | null>(null);
    /** Minimap + satellite tiles (from map.dat, or a file scan without one). */
    tiles = $state.raw<MapTileDto[]>([]);
    explored = $state.raw<ExploredChunk[]>([]);
    dataLoaded = $state(false);
    otmmPath = $state<string | null>(null);
    otmmFloors = $state.raw<OtmmFloorInfo[]>([]);
    /** Marker icon strip: blob URL (CSS) + decoded image (canvas); null = dots. */
    iconsUrl = $state<string | null>(null);
    iconsImg = $state.raw<HTMLImageElement | null>(null);

    // ---- markers ----
    markers = $state.raw<EditableMarker[]>([]);
    markersLoaded = $state(false);
    /** Another minimapmarkers.bin opened for viewing (read-only); null = the client's own file. */
    markersFile = $state<string | null>(null);
    selectedId = $state<number | null>(null);
    hover = $state.raw<HoverInfo | null>(null);
    private baseline = new Map<number, string>();
    private nextId = 1;

    // ---- map edits: paint & region imports ----
    paintTool = $state<PaintTool>('brush');
    /** Brush / rectangle colour (argb; `VOID_ARGB` = erase). */
    paintColor = $state(argbOf(DEFAULT_PAINT_RGB));
    brushSize = $state(1);
    history = $state.raw<EditHistory>(EMPTY_HISTORY);
    /** Bumped when paint chunks appear / disappear (the viewport re-lists them). */
    paintChunksVersion = $state(0);
    /** Bumped when the punch masks of staged void on upper floors change (the viewport recomposes). */
    paintPunchVersion = $state(0);
    rectDraft = $state.raw<RectDraft | null>(null);
    importDraft = $state.raw<ImportDraft | null>(null);
    /** Pending map edits drawn over the map. */
    readonly paint = new PaintLayer({
        chunksChanged: () => this.paintChunksVersion++,
        punchChanged: () => this.paintPunchVersion++,
    });
    private stroke: StrokeEntry | null = null;
    private strokeArgb = VOID_ARGB;
    private strokeLast: FieldPos | null = null;
    /** Base layer to go back to when an import or the replace wizard ends. */
    private baseBefore: BaseLayer | null = null;
    private pickTiles = new Map<string, { w: number; h: number; data: Uint8ClampedArray }>();

    // ---- map edits: areas & NPCs ----
    areas = $state.raw<AreaDto[]>([]);
    npcs = $state.raw<EditableNpc[]>([]);
    /** Area picked in the Areas list / areas editor (shared: highlighted on the map in every mode). */
    selectedAreaId = $state<number | null>(null);
    /** Subarea under the pointer on the map (its row is highlighted in the Areas list). */
    hoverZoneId = $state<number | null>(null);
    selectedNpcId = $state<number | null>(null);
    /** Areas mode: the next click on the map adds an NPC there. */
    addingNpc = $state(false);
    private areaBaseline = new Map<number, string>();
    private npcBaseline = new Map<number, string>();
    private nextNpcId = 0;

    // ---- map writes ----
    busy = $state<MapWrite>('');
    progress = $state.raw<CommitProgress | null>(null);
    /** Bumped after every map write (the backups list reloads). */
    backupsVersion = $state(0);

    get view(): ViewTransform {
        return { zoom: this.zoom, panX: this.panX, panY: this.panY };
    }

    get effectiveBase(): BaseLayer {
        return effectiveBaseLayer(this.base, this.floor);
    }

    /** File-name scales the active map/surface layer has (none for explored / .otmm). */
    layerScales = $derived.by((): number[] => {
        const kind = layerTileKind(this.effectiveBase);
        if (!kind) return [];
        return [...new Set(this.tiles.filter((t) => t.kind === kind && t.exists).map((t) => t.scale))].sort((a, b) => a - b);
    });

    /** Scale drawn now: the forced one when the layer has it, else the client's zoom-driven pick. */
    activeScale = $derived.by((): number | null => {
        const scales = this.layerScales;
        if (typeof this.scale === 'number' && scales.includes(this.scale)) return this.scale;
        return pickScale(scales, this.zoom);
    });

    selectedZone = $derived.by((): SelectedZone | null => {
        const id = this.selectedAreaId;
        const area = id === null ? undefined : this.areas.find((a) => a.area_id === id);
        if (!area) return null;
        const subareas = this.mapdat?.subareas ?? [];
        return { id: area.area_id, ids: area.area_type === 'area' ? area.subarea_ids : [area.area_id], extent: zoneExtent(area, subareas) };
    });

    get selected(): EditableMarker | null {
        const id = this.selectedId;
        return id === null ? null : (this.markers.find((m) => m.id === id) ?? null);
    }

    /** Staged marker changes: added + edited + removed markers. */
    get pendingCount(): number {
        return countChanges(this.markers, this.baseline, markerKey);
    }

    /** The official grid edits are accepted on (null without a map.dat). */
    get grid(): GridBounds | null {
        return this.mapdat?.grid ?? null;
    }

    get areaChanges(): number {
        return countChanges(
            this.areas.map((a) => ({ ...a, id: a.area_id })),
            this.areaBaseline,
            ({ id: _id, ...a }) => areaKey(a),
        );
    }

    get npcChanges(): number {
        return countChanges(this.npcs, this.npcBaseline, npcKey);
    }

    /** Staged map edits: strokes + imports + changed areas + changed NPCs. */
    get mapPendingCount(): number {
        return this.history.done.length + this.areaChanges + this.npcChanges;
    }

    /** Painting applies here: a client map, floor 0-7, Map or Surface view. */
    get canPaint(): boolean {
        const layer = this.effectiveBase;
        return this.mapdat !== null && isEditFloor(this.floor) && (layer === 'map' || layer === 'surface');
    }

    /** Status line text; `isError` shows it in the error colour. */
    setStatus(text: string, isError = false) {
        this.status = text;
        this.statusIsError = isError;
    }

    // ---- view ----
    setView(v: ViewTransform) {
        this.zoom = v.zoom;
        this.panX = v.panX;
        this.panY = v.panY;
    }

    clampZoom(z: number): number {
        const ext = this.fitExtent;
        const min = ext && this.viewW > 0 && this.viewH > 0 ? Math.min((Math.min(this.viewW / ext.w, this.viewH / ext.h) * FIT_MARGIN) / 4, MAX_ZOOM) : 1 / 64;
        return Math.min(MAX_ZOOM, Math.max(min, z));
    }

    /** Zoom by `factor` keeping the world point under (sx, sy) in place. */
    zoomAt(sx: number, sy: number, factor: number) {
        const z = this.clampZoom(this.zoom * factor);
        // The limits move with the viewport/extent: never let the clamp turn
        // a zoom-out into a zoom-in (or vice versa).
        if (factor < 1 ? z >= this.zoom : z <= this.zoom) return;
        this.setView(zoomAround(this.view, sx, sy, z));
    }

    zoomBy(factor: number) {
        this.zoomAt(this.viewW / 2, this.viewH / 2, factor);
    }

    fitView() {
        const ext = this.fitExtent;
        if (!ext || this.viewW <= 0 || this.viewH <= 0) return;
        this.setView(fitTransform(ext, this.viewW, this.viewH, FIT_MARGIN, MAX_ZOOM));
    }

    /** Centre the field (x, y), zooming in to at least 2 px per field. */
    centerOn(x: number, y: number) {
        this.setView(centerTransform(Math.max(this.zoom, 2), x, y, this.viewW, this.viewH));
    }

    /**
     * Select zone (area) `id` and show it: its zone masks framed, else its
     * label centred, on floor 7 when the viewed floor is underground (zones
     * are floor-7 data). Returns false when it has no position on the map
     * (it stays selected).
     */
    focusZone(id: number): boolean {
        this.selectedAreaId = id;
        const area = this.areas.find((a) => a.area_id === id);
        if (!area) return false;
        const subareas = this.mapdat?.subareas ?? [];
        const extent = zoneExtent(area, subareas);
        const label = area.label ?? buildLabels([area], subareas)[0] ?? null;
        if (!extent && !label) return false;
        if (!isAboveGround(this.floor)) this.setFloor(GROUND_FLOOR);
        const view = zoneFocusView(extent, label, surfaceShift(this.floor) ?? 0, this.viewW, this.viewH, FIT_MARGIN, Math.max(this.zoom, 2), (z) => this.clampZoom(z));
        if (view) this.setView(view);
        return view !== null;
    }

    setFloor(z: number) {
        this.floor = clampFloor(z);
        const sel = this.selected;
        if (sel && sel.z !== this.floor) this.selectedId = null;
        const npc = this.npcs.find((n) => n.id === this.selectedNpcId);
        if (npc && npc.z !== this.floor) this.selectedNpcId = null;
    }

    /** Switch the editing mode (the caller already confirmed dropping anything). */
    setMode(mode: EditorMode) {
        if (mode === this.mode) return;
        const leaving = this.mode;
        if (leaving === 'paint') {
            this.cancelImport();
            this.cancelStroke();
            this.rectDraft = null;
        }
        if (leaving === 'areas') this.addingNpc = false;
        if (leaving === 'replace') this.restoreBase();
        this.mode = mode;
        this.rightTab = 'mode';
        if (mode === 'paint' && this.base !== 'map' && this.base !== 'surface') this.base = 'map';
        if (mode === 'areas') {
            this.overlays.labels = true;
            this.overlays.npcs = true;
        }
    }

    /** Show `layer` for a while (import source, replace preview); `restoreBase` goes back. */
    showBaseTemporarily(layer: BaseLayer) {
        this.baseBefore ??= this.base;
        this.base = layer;
    }

    restoreBase() {
        if (this.baseBefore === null) return;
        this.base = this.baseBefore;
        this.baseBefore = null;
    }

    // ---- data ----
    /**
     * Take a (new) map.dat: tiles, areas and NPCs become the baseline and every
     * staged map edit is dropped (they were made against the previous map).
     */
    private adoptMapDat(md: MapDatSummary | null) {
        this.mapdat = md;
        this.tiles = md?.tiles ?? [];
        this.areas = md?.areas ?? [];
        this.areaBaseline = new Map(this.areas.map((a) => [a.area_id, areaKey(a)]));
        const npcs = (md?.npcs ?? []).map((n) => ({ ...n, id: n.index }));
        this.npcs = npcs;
        this.npcBaseline = new Map(npcs.map((n) => [n.id, npcKey(n)]));
        this.nextNpcId = npcs.length;
        this.selectedAreaId = null;
        this.hoverZoneId = null;
        this.selectedNpcId = null;
        this.clearPaint();
        this.pickTiles.clear();
    }

    /** Same files in the same order: keep the old array so the viewport does not re-decode. */
    private static samePaths(a: readonly { path: string }[], b: readonly { path: string }[]): boolean {
        return a.length === b.length && a.every((x, i) => x.path === b[i].path);
    }

    /**
     * (Re)load the client's map.dat. A different map file (or `force`) replaces
     * the data and drops the staged map edits; the same file keeps them.
     * Without a catalog `map` entry the minimap tile files are listed instead.
     * Returns the load error, verbatim.
     */
    async loadMapData(force = false): Promise<string | null> {
        try {
            const md = await loadMapDat(this.tibiaPath);
            // map.dat names are content hashes: the same path is the same data.
            if (force || this.mapdat?.map_path !== md.map_path) this.adoptMapDat(md);
            return null;
        } catch (e) {
            if (this.mapdat) this.adoptMapDat(null);
            const tiles = await listTilesWithoutMapDat(this.tibiaPath).catch((): MapTileDto[] => []);
            if (!MinimapStore.samePaths(this.tiles, tiles)) this.tiles = tiles;
            return errorMessage(e);
        }
    }

    // ---- markers ----
    private adopt(list: MarkerDto[]) {
        const markers = list.map((m) => ({ ...m, id: this.nextId++ }));
        this.baseline = new Map(markers.map((m) => [m.id, markerKey(m)]));
        this.markers = markers;
        this.selectedId = null;
    }

    /** Viewing another marker file: no editing, nothing to save. */
    get readOnlyMarkers(): boolean {
        return this.markersFile !== null;
    }

    /** (Re)load the markers from disk (the client's file or the opened one), dropping staged edits. */
    async loadMarkers(): Promise<string | null> {
        this.markersLoaded = false;
        try {
            const file = this.markersFile;
            this.adopt(await (file === null ? loadClientMarkers(this.tibiaPath) : loadMarkerFile(file)));
            return null;
        } catch (e) {
            this.adopt([]);
            return errorMessage(e);
        } finally {
            this.markersLoaded = true;
        }
    }

    /** Make markers of `type` visible (overlay on, type filter checked). */
    private showMarkerType(type: number) {
        if (!this.overlays.markers) this.overlays.markers = true;
        if (this.markerTypes[type] === false) {
            const types = this.markerTypes.slice();
            types[type] = true;
            this.markerTypes = types;
        }
    }

    /** Show another marker file read-only (`null` = back to the client's file). */
    openMarkersFile(path: string | null): Promise<string | null> {
        this.markersFile = path;
        if (path !== null && this.mode === 'markers') this.setMode('view');
        return this.loadMarkers();
    }

    select(id: number | null) {
        this.selectedId = id;
    }

    /**
     * New marker on field (x, y, z): type 0, empty description (like the
     * client's default). The markers overlay and the type filter are turned on
     * so the new marker is visible and can be dragged / selected on the map.
     */
    addMarker(x: number, y: number, z: number): number {
        const m: EditableMarker = { id: this.nextId++, x, y, z, type: 0, description: '', unknown_4: 0 };
        this.showMarkerType(m.type);
        this.markers = [...this.markers, m];
        this.selectedId = m.id;
        return m.id;
    }

    updateMarker(id: number, patch: Partial<Pick<MarkerDto, 'x' | 'y' | 'z' | 'type' | 'description'>>) {
        const i = this.markers.findIndex((m) => m.id === id);
        if (i < 0) return;
        const next = this.markers.slice();
        next[i] = { ...next[i], ...patch };
        this.markers = next;
        if (patch.type !== undefined) this.showMarkerType(patch.type);
    }

    deleteMarker(id: number) {
        this.markers = this.markers.filter((m) => m.id !== id);
        if (this.selectedId === id) this.selectedId = null;
    }

    /** Write the staged markers (file order kept, new ones appended); the new baseline is what was written. */
    async saveMarkers(): Promise<SaveMarkersResult> {
        const snapshot = this.markers;
        const result = await saveClientMarkers(
            this.tibiaPath,
            snapshot.map(({ id: _id, ...m }) => m),
        );
        this.baseline = new Map(snapshot.map((m) => [m.id, markerKey(m)]));
        // Re-assign so readers of pendingCount (which also reads the baseline) recompute.
        this.markers = this.markers.slice();
        return result;
    }

    // ---- paint ----
    /** Start a brush / eraser stroke at field `f` of the viewed floor. */
    beginStroke(f: FieldPos) {
        if (!this.canPaint) return;
        this.stroke = { kind: 'stroke', z: this.floor, fields: new Map() };
        this.strokeArgb = this.paintTool === 'eraser' ? VOID_ARGB : this.paintColor;
        this.strokeLast = f;
        this.extendStroke(f);
    }

    /** Continue the stroke to field `f` (the segment from the last field is stamped). */
    extendStroke(f: FieldPos) {
        const s = this.stroke;
        const g = this.grid;
        if (!s || !g || !this.strokeLast) return;
        const stamped = new Map<number, number>();
        stampLine(stamped, g, this.strokeLast, f, this.brushSize, this.strokeArgb);
        for (const [key, argb] of stamped) s.fields.set(key, argb);
        this.paint.setFields(s.z, stamped);
        this.strokeLast = f;
    }

    endStroke() {
        const s = this.stroke;
        this.stroke = null;
        this.strokeLast = null;
        if (s) this.history = pushEdit(this.history, s);
    }

    /** Drop an unfinished stroke (pointer lost, mode switch). */
    cancelStroke() {
        if (!this.stroke) return;
        this.stroke = null;
        this.strokeLast = null;
        this.paint.rebuild(this.history.done);
    }

    beginRect(f: FieldPos) {
        if (this.canPaint) this.rectDraft = { z: this.floor, a: f, b: f };
    }

    moveRect(f: FieldPos) {
        const r = this.rectDraft;
        if (r && (r.b.x !== f.x || r.b.y !== f.y)) this.rectDraft = { ...r, b: f };
    }

    /** Fill the dragged rectangle (clipped to the grid) with the paint colour. */
    endRect() {
        const r = this.rectDraft;
        const g = this.grid;
        this.rectDraft = null;
        if (!r || !g) return;
        const clipped = intersectRect(rectFromCorners(r.a, r.b), gridRect(g));
        if (!clipped) return;
        if (clipped.w * clipped.h > MAX_RECT_FIELDS) {
            this.setStatus(translate('minimap.paint.rectTooBig', { w: clipped.w, h: clipped.h, max: MAX_RECT_FIELDS }), true);
            return;
        }
        const fields = new Map<number, number>();
        fillRect(fields, g, clipped, this.paintColor);
        this.paint.setFields(r.z, fields);
        this.history = pushEdit(this.history, { kind: 'stroke', z: r.z, fields });
    }

    undo() {
        if (this.stroke || this.history.done.length === 0) return;
        this.history = undoEdit(this.history);
        this.paint.rebuild(this.history.done);
    }

    redo() {
        if (this.stroke || this.history.undone.length === 0) return;
        this.history = redoEdit(this.history);
        this.paint.rebuild(this.history.done);
    }

    /** Clear colour of the base layer, used for void fields of the ground floor in the paint overlay. */
    setPaintVoidColor(hex: string) {
        if (this.paint.setVoidColor(hex)) this.paint.rebuild(this.history.done);
    }

    private clearPaint() {
        this.cancelImport();
        this.stroke = null;
        this.strokeLast = null;
        this.rectDraft = null;
        this.history = EMPTY_HISTORY;
        this.paint.clear();
    }

    /** Current colour (argb) of field (x, y, z): the staged edit (strokes and imports), else the minimap-32 tile. */
    async colorAt(x: number, y: number, z: number): Promise<number> {
        const pending = pendingColorAt(this.history.done, x, y, z);
        if (pending !== undefined) return pending;
        const tile = this.tiles.find(
            (t) => t.kind === 'minimap' && t.scale === 32 && t.z === z && t.exists && x >= t.x && y >= t.y && x < t.x + t.fields_w && y < t.y + t.fields_h,
        );
        if (!tile) return VOID_ARGB;
        let px = this.pickTiles.get(tile.path);
        if (!px) {
            const img = await decodeImage(await getTileBmp(tile.path), 'image/bmp');
            px = { w: img.width, h: img.height, data: imagePixels(img, 0, 0, img.width, img.height, img.width, img.height) };
            if (this.pickTiles.size >= PICK_CACHE) this.pickTiles.delete(this.pickTiles.keys().next().value ?? '');
            this.pickTiles.set(tile.path, px);
        }
        const lx = x - tile.x;
        const ly = y - tile.y;
        if (lx >= px.w || ly >= px.h) return VOID_ARGB;
        const o = (ly * px.w + lx) * 4;
        return argbOfPixel(px.data[o], px.data[o + 1], px.data[o + 2], px.data[o + 3]);
    }

    /** Eyedropper: take the colour of field `f` (viewed floor) and go back to the brush. */
    async pickColor(f: FieldPos) {
        if (!this.canPaint) return;
        try {
            this.paintColor = await this.colorAt(f.x, f.y, this.floor);
            this.paintTool = 'brush';
        } catch (e) {
            this.setStatus(errorMessage(e), true);
        }
    }

    // ---- region import ----
    setImportDraft(draft: ImportDraft | null) {
        this.importDraft = draft;
    }

    /** Drop the import being set up and show the base layer it replaced. */
    cancelImport() {
        if (!this.importDraft) return;
        this.importDraft = null;
        this.restoreBase();
    }

    /** Stage the import being set up as an edit (drawn at its destination). */
    stageImport(): boolean {
        const d = this.importDraft;
        if (!d?.src || !d.dest || !d.pixels) return false;
        const src = d.source.kind === 'otmm' ? { ...d.src, z: d.srcZ } : { ...d.src };
        this.history = pushEdit(this.history, { kind: 'import', source: d.source, src, dest: d.dest, pixels: d.pixels });
        this.paint.drawRegion(d.dest.z, d.dest.x, d.dest.y, d.src.w, d.src.h, d.pixels);
        this.importDraft = null;
        this.restoreBase();
        return true;
    }

    // ---- areas ----
    updateArea(id: number, patch: Partial<Pick<AreaDto, 'name' | 'alias' | 'reject_donations' | 'label'>>) {
        const i = this.areas.findIndex((a) => a.area_id === id);
        if (i < 0) return;
        const next = this.areas.slice();
        next[i] = { ...next[i], ...patch };
        this.areas = next;
    }

    /**
     * Ids removed with area `id`: itself and, for an AREA, the subareas no
     * other AREA lists.
     */
    areaIdsToDelete(id: number): number[] {
        const area = this.areas.find((a) => a.area_id === id);
        if (!area) return [];
        if (area.area_type !== 'area') return [id];
        const listedElsewhere = new Set(this.areas.filter((a) => a.area_id !== id && a.area_type === 'area').flatMap((a) => a.subarea_ids));
        return [id, ...area.subarea_ids.filter((s) => !listedElsewhere.has(s))];
    }

    /** NPCs whose subarea is one of `ids`. */
    npcsInSubareas(ids: readonly number[]): number {
        const set = new Set(ids);
        return this.npcs.filter((n) => n.subarea_id !== null && set.has(n.subarea_id)).length;
    }

    /** Remove areas `ids`: references to them are dropped (parents' lists, NPC subareas). */
    deleteAreas(ids: readonly number[]) {
        const removed = new Set(ids);
        this.areas = this.areas
            .filter((a) => !removed.has(a.area_id))
            .map((a) => (a.subarea_ids.some((s) => removed.has(s)) ? { ...a, subarea_ids: a.subarea_ids.filter((s) => !removed.has(s)) } : a));
        if (this.npcs.some((n) => n.subarea_id !== null && removed.has(n.subarea_id))) {
            this.npcs = this.npcs.map((n) => (n.subarea_id !== null && removed.has(n.subarea_id) ? { ...n, subarea_id: null } : n));
        }
        if (this.selectedAreaId !== null && removed.has(this.selectedAreaId)) this.selectedAreaId = null;
    }

    clearAreas() {
        this.deleteAreas(this.areas.map((a) => a.area_id));
    }

    // ---- NPCs ----
    addNpc(x: number, y: number, z: number, subareaId: number | null): number {
        const npc: EditableNpc = { id: this.nextNpcId++, index: 0, name: translate('minimap.npcs.newName'), x, y, z, subarea_id: subareaId };
        this.npcs = [...this.npcs, npc];
        this.selectedNpcId = npc.id;
        return npc.id;
    }

    updateNpc(id: number, patch: Partial<Pick<NpcDto, 'name' | 'x' | 'y' | 'z' | 'subarea_id'>>) {
        const i = this.npcs.findIndex((n) => n.id === id);
        if (i < 0) return;
        const next = this.npcs.slice();
        next[i] = { ...next[i], ...patch };
        this.npcs = next;
    }

    deleteNpc(id: number) {
        this.npcs = this.npcs.filter((n) => n.id !== id);
        if (this.selectedNpcId === id) this.selectedNpcId = null;
    }

    clearNpcs() {
        this.npcs = [];
        this.selectedNpcId = null;
    }

    // ---- map writes ----
    /** The commit request of the staged map edits (null when nothing is staged or no map is loaded). */
    buildCommitRequest(): CommitRequest | null {
        const md = this.mapdat;
        if (!md || this.mapPendingCount === 0) return null;
        const request: CommitRequest = { base_map_file: md.map_file, ops: buildOps(this.history.done) };
        if (this.areaChanges > 0) request.areas = this.areas;
        if (this.npcChanges > 0) request.npcs = this.npcs.map(({ id: _id, ...n }, index) => ({ ...n, index }));
        return request;
    }

    /**
     * Run one map write with its progress events, then load the new map. The
     * write stays `busy` until the reload is done, so no edit can be staged
     * against the old map meanwhile; the backups list refreshes afterwards.
     */
    private async runWrite<T>(kind: Exclude<MapWrite, ''>, write: () => Promise<T>): Promise<T> {
        this.busy = kind;
        this.progress = null;
        const unlisten = await onCommitProgress((p) => (this.progress = p)).catch((e: unknown) => {
            console.warn('commit progress unavailable:', e);
            return null;
        });
        try {
            const result = await write();
            await this.loadMapData(true);
            return result;
        } finally {
            unlisten?.();
            this.busy = '';
            this.progress = null;
            this.backupsVersion++;
        }
    }

    /** Write the staged map edits into the client, then load the new map (the edits become its baseline). */
    async commitMap(): Promise<CommitResult> {
        const request = this.buildCommitRequest();
        if (!request) throw new Error(translate('minimap.mapSave.nothing'));
        return this.runWrite('commit', () => commitMapEdits(this.tibiaPath, request));
    }

    /** Rebuild the client's map from an .otmm, then load it (staged map edits are dropped). */
    async replaceMap(otmmPath: string, keepAreasNpcs: boolean): Promise<CommitResult> {
        return this.runWrite('replace', () => replaceMapFromOtmm(this.tibiaPath, otmmPath, keepAreasNpcs));
    }

    /** Make a backup's map active again, then load it (staged map edits are dropped). */
    async restoreBackup(name: string): Promise<string> {
        return this.runWrite('restore', () => restoreMapBackup(this.tibiaPath, name));
    }

    /** Drop every staged map edit (paint, imports, areas, NPCs) and reload the client's map. */
    discardMapEdits(): Promise<string | null> {
        return this.loadMapData(true);
    }
}

export const minimap = new MinimapStore();
