// Pure world/screen math for the Cyclopedia map screen (no DOM, no Svelte).
//
// Frames: "world" = map fields of the floor being viewed (x, y as the server
// uses them). The client draws floor f shifted by +f fields, so data stored on
// floor d appears on the viewed floor v shifted by (d - v) fields; labels and
// zones live on floor 7 and therefore shift by (7 - v), and so do the floor-7
// tiles stacked under an upper floor's map / surface view.

import type { AreaDto, SubareaDto } from "../../../services/minimapService";

/** World rectangle, in map fields. */
export interface WorldRect {
    x: number;
    y: number;
    w: number;
    h: number;
}

/** screen = world * zoom + pan (viewport-local CSS px). */
export interface ViewTransform {
    zoom: number;
    panX: number;
    panY: number;
}

export interface FieldPos {
    x: number;
    y: number;
}

/** Tibia's surface level; floors 0-7 are above ground, 8-15 underground. */
export const GROUND_FLOOR = 7;
export const MIN_FLOOR = 0;
export const MAX_FLOOR = 15;
/** Opacity of markers of another above-ground floor (client value). */
export const OTHER_FLOOR_MARKER_ALPHA = 0.4;
/** Cells of the client's marker icon strip (`images/minimap/markers.png`). */
export const MARKER_TYPE_COUNT = 20;
/** Side of one marker icon cell in the strip, in px. */
export const MARKER_ICON_PX = 11;

export const isAboveGround = (z: number): boolean => z <= GROUND_FLOOR;

export function clampFloor(z: number): number {
    return Math.min(MAX_FLOOR, Math.max(MIN_FLOOR, Math.round(z)));
}

// ---- view ------------------------------------------------------------------

export function worldToScreen(v: ViewTransform, wx: number, wy: number): FieldPos {
    return { x: wx * v.zoom + v.panX, y: wy * v.zoom + v.panY };
}

export function screenToWorld(v: ViewTransform, sx: number, sy: number): FieldPos {
    return { x: (sx - v.panX) / v.zoom, y: (sy - v.panY) / v.zoom };
}

/** Integer field under a screen point. */
export function fieldAt(v: ViewTransform, sx: number, sy: number): FieldPos {
    const w = screenToWorld(v, sx, sy);
    return { x: Math.floor(w.x), y: Math.floor(w.y) };
}

/** New view that scales to `zoom` while keeping the world point under (sx, sy) fixed. */
export function zoomAround(v: ViewTransform, sx: number, sy: number, zoom: number): ViewTransform {
    const w = screenToWorld(v, sx, sy);
    return { zoom, panX: sx - w.x * zoom, panY: sy - w.y * zoom };
}

/** View that fits `ext` centred in a `viewW` x `viewH` viewport. */
export function fitTransform(ext: WorldRect, viewW: number, viewH: number, margin: number, maxZoom: number): ViewTransform {
    const zoom = Math.min(maxZoom, Math.min(viewW / ext.w, viewH / ext.h) * margin);
    return {
        zoom,
        panX: (viewW - ext.w * zoom) / 2 - ext.x * zoom,
        panY: (viewH - ext.h * zoom) / 2 - ext.y * zoom,
    };
}

/** View with the centre of field (x, y) in the middle of the viewport. */
export function centerTransform(zoom: number, x: number, y: number, viewW: number, viewH: number): ViewTransform {
    return { zoom, panX: viewW / 2 - (x + 0.5) * zoom, panY: viewH / 2 - (y + 0.5) * zoom };
}

// ---- floors ------------------------------------------------------------------

/** Fields to add to data stored on floor `dataZ` to draw it on floor `viewZ`. */
export function floorShift(dataZ: number, viewZ: number): number {
    return dataZ - viewZ;
}

/** Shift of floor-7 data (area labels, zones) on `viewZ`; `null` = hidden (underground). */
export function surfaceShift(viewZ: number): number | null {
    return isAboveGround(viewZ) ? floorShift(GROUND_FLOOR, viewZ) : null;
}

/**
 * Marker opacity on the viewed floor (client rule): 1 on its own floor, 0.4 on
 * another floor when both are above ground, otherwise hidden (0).
 */
export function markerAlpha(markerZ: number, viewZ: number): number {
    if (markerZ === viewZ) return 1;
    return isAboveGround(markerZ) && isAboveGround(viewZ) ? OTHER_FLOOR_MARKER_ALPHA : 0;
}

// ---- base layers & tile scale --------------------------------------------------

export type BaseLayer = "map" | "surface" | "explored" | "otmm";

/** The static map/surface tiles only exist on floors 0-7: below that the client shows the explored layer. */
export function effectiveBaseLayer(base: BaseLayer, floor: number): BaseLayer {
    return (base === "map" || base === "surface") && !isAboveGround(floor) ? "explored" : base;
}

/**
 * Floors whose tiles make up `layer` on the viewed floor, deepest first (the
 * client's draw order, so the viewed floor ends on top). Map / surface on
 * floors 0-7 stack floors 7 down to `viewZ` (upper floors are mostly
 * transparent); every other case is the viewed floor alone.
 */
export function stackedFloors(layer: BaseLayer, viewZ: number): number[] {
    if (layerTileKind(layer) === null || !isAboveGround(viewZ)) return [viewZ];
    const out: number[] = [];
    for (let d = GROUND_FLOOR; d >= viewZ; d--) out.push(d);
    return out;
}

/** One base canvas of a stack: `floors` deepest first, `top` drawn last. */
export interface BaseSegment {
    floors: number[];
    top: number;
    /** An upper floor with staged edits: its own pixels under staged void are removed. */
    punch: boolean;
}

/**
 * Split stacked floors (deepest first) into base canvases so that each floor
 * with staged edits ends a canvas: its edits are drawn right above its own
 * tiles and under the floors above it (the client's order). Such a floor above
 * the ground floor gets a canvas of its own, so staged void only removes its
 * own pixels and the deeper floors show through.
 */
export function baseSegments(stack: readonly number[], painted: ReadonlySet<number>): BaseSegment[] {
    const out: BaseSegment[] = [];
    let run: number[] = [];
    const close = () => {
        if (run.length > 0) out.push({ floors: run, top: run[run.length - 1], punch: false });
        run = [];
    };
    for (const d of stack) {
        if (painted.has(d)) {
            close();
            out.push({ floors: [d], top: d, punch: d < GROUND_FLOOR });
        } else {
            run.push(d);
        }
    }
    close();
    return out;
}

/** Stacking order in the map: floor `z`'s base canvas, then its staged edits, then the floor above. */
export function stackZIndex(z: number, edits: boolean): number {
    return 2 * (MAX_FLOOR - z) + (edits ? 1 : 0);
}

/** map.dat tile kind behind a static base layer (null for explored / .otmm). */
export function layerTileKind(layer: BaseLayer): "minimap" | "satellite" | null {
    if (layer === "map") return "minimap";
    if (layer === "surface") return "satellite";
    return null;
}

/** Tile pixels per field of a file-name scale (16 → 2, 32 → 1, 64 → 0.5). */
export function pxPerField(scale: number): number {
    return 32 / scale;
}

/**
 * Client scale pick: the most detailed scale whose px per field is <= the
 * screen px per field; when none is, the least detailed one.
 */
export function pickScale(scales: readonly number[], screenPxPerField: number): number | null {
    if (scales.length === 0) return null;
    const detailedFirst = [...scales].sort((a, b) => a - b);
    for (const s of detailedFirst) {
        if (pxPerField(s) <= screenPxPerField + 1e-9) return s;
    }
    return detailedFirst[detailedFirst.length - 1];
}

// ---- markers on screen -----------------------------------------------------------

/** Icon side in device px: 11 px (22 px when zoomed in), whole multiples of the cell so it stays crisp. */
export function markerIconDevicePx(zoom: number, dpr: number, largeZoom = 4): number {
    const css = zoom >= largeZoom ? MARKER_ICON_PX * 2 : MARKER_ICON_PX;
    return MARKER_ICON_PX * Math.max(1, Math.round((css * dpr) / MARKER_ICON_PX));
}

/** Screen centre (CSS px) of the field (x, y) drawn with a floor shift. */
export function fieldCenterOnScreen(v: ViewTransform, x: number, y: number, shift: number): FieldPos {
    return worldToScreen(v, x + shift + 0.5, y + shift + 0.5);
}

// ---- spatial index -------------------------------------------------------------

/** Uniform grid buckets over field positions, for hit-testing thousands of points. */
export class BucketIndex<T> {
    private readonly buckets = new Map<number, T[]>();
    private readonly size: number;
    private readonly pos: (item: T) => FieldPos;

    constructor(items: Iterable<T>, pos: (item: T) => FieldPos, size = 64) {
        this.size = size;
        this.pos = pos;
        for (const item of items) {
            const p = pos(item);
            const key = this.key(Math.floor(p.x / size), Math.floor(p.y / size));
            const list = this.buckets.get(key);
            if (list) list.push(item);
            else this.buckets.set(key, [item]);
        }
    }

    private key(bx: number, by: number): number {
        return (bx + 32768) * 65536 + (by + 32768);
    }

    /** Items whose position lies in [x0, x1] x [y0, y1] (fields). */
    query(x0: number, y0: number, x1: number, y1: number, visit: (item: T) => void): void {
        const s = this.size;
        for (let by = Math.floor(y0 / s); by <= Math.floor(y1 / s); by++) {
            for (let bx = Math.floor(x0 / s); bx <= Math.floor(x1 / s); bx++) {
                const list = this.buckets.get(this.key(bx, by));
                if (!list) continue;
                for (const item of list) {
                    const p = this.pos(item);
                    if (p.x >= x0 && p.x <= x1 && p.y >= y0 && p.y <= y1) visit(item);
                }
            }
        }
    }

    /**
     * Item whose field centre is nearest to the world point (wx, wy) within
     * `radius` fields (square test, ties → the later item, i.e. drawn on top).
     */
    nearest(wx: number, wy: number, radius: number): T | null {
        let best: T | null = null;
        let bestD = Infinity;
        this.query(wx - radius - 0.5, wy - radius - 0.5, wx + radius - 0.5, wy + radius - 0.5, (item) => {
            const p = this.pos(item);
            const dx = Math.abs(p.x + 0.5 - wx);
            const dy = Math.abs(p.y + 0.5 - wy);
            if (dx > radius || dy > radius) return;
            const d = dx * dx + dy * dy;
            if (d <= bestD) {
                bestD = d;
                best = item;
            }
        });
        return best;
    }
}

// ---- areas & labels ---------------------------------------------------------------

export function unionRect(rects: readonly WorldRect[]): WorldRect | null {
    if (rects.length === 0) return null;
    let x0 = Infinity;
    let y0 = Infinity;
    let x1 = -Infinity;
    let y1 = -Infinity;
    for (const r of rects) {
        x0 = Math.min(x0, r.x);
        y0 = Math.min(y0, r.y);
        x1 = Math.max(x1, r.x + r.w);
        y1 = Math.max(y1, r.y + r.h);
    }
    return { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
}

export const subareaRect = (s: SubareaDto): WorldRect => ({ x: s.x, y: s.y, w: s.fields_w, h: s.fields_h });

export interface MapLabel {
    id: number;
    name: string;
    kind: "area" | "subarea";
    /** Floor-7 field the label is centred on. */
    x: number;
    y: number;
}

/**
 * Caption positions like the client: `label_coordinate` when set, else the
 * centre of the subarea's mask extent (an area: the union of its subareas').
 */
export function buildLabels(areas: readonly AreaDto[], subareas: readonly SubareaDto[]): MapLabel[] {
    const extentById = new Map<number, WorldRect>();
    for (const s of subareas) extentById.set(s.area_id, subareaRect(s));
    const out: MapLabel[] = [];
    for (const a of areas) {
        if (a.area_type === "none" || !a.name) continue;
        let pos: FieldPos | null = a.label ? { x: a.label.x, y: a.label.y } : null;
        if (!pos) {
            const ids = a.area_type === "area" ? a.subarea_ids : [a.area_id];
            const ext = unionRect(ids.flatMap((id) => extentById.get(id) ?? []));
            if (ext) pos = { x: Math.floor(ext.x + ext.w / 2), y: Math.floor(ext.y + ext.h / 2) };
        }
        if (pos) out.push({ id: a.area_id, name: a.name, kind: a.area_type, x: pos.x, y: pos.y });
    }
    return out;
}

/** Floor-7 extent of an area's zone masks (an AREA: its subareas', else its own); null without masks. */
export function zoneExtent(area: AreaDto, subareas: readonly SubareaDto[]): WorldRect | null {
    const ids = new Set(area.area_type === "area" ? area.subarea_ids : [area.area_id]);
    return unionRect(subareas.filter((s) => ids.has(s.area_id)).map(subareaRect));
}

/** Largest zoom (px per field) a zone is framed at: small zones are not blown up. */
export const ZONE_FOCUS_MAX_ZOOM = 4;

/**
 * View showing a zone on a floor where floor-7 data is shifted by `shift`
 * fields: its extent fitted (`margin`, at most ZONE_FOCUS_MAX_ZOOM) and
 * centred, else its label field centred at `labelZoom`; `clamp` applies the
 * view's zoom limits first. Null when the zone has neither.
 */
export function zoneFocusView(
    extent: WorldRect | null,
    label: FieldPos | null,
    shift: number,
    viewW: number,
    viewH: number,
    margin: number,
    labelZoom: number,
    clamp: (zoom: number) => number,
): ViewTransform | null {
    if (extent) {
        const zoom = clamp(Math.min(ZONE_FOCUS_MAX_ZOOM, Math.min(viewW / extent.w, viewH / extent.h) * margin));
        return {
            zoom,
            panX: viewW / 2 - (extent.x + shift + extent.w / 2) * zoom,
            panY: viewH / 2 - (extent.y + shift + extent.h / 2) * zoom,
        };
    }
    return label ? centerTransform(clamp(labelZoom), label.x + shift, label.y + shift, viewW, viewH) : null;
}

/** Subarea id → parent area id (the AREA whose `subarea_ids` list it). */
export function parentAreas(areas: readonly AreaDto[]): Map<number, number> {
    const parent = new Map<number, number>();
    for (const a of areas) {
        if (a.area_type !== "area") continue;
        for (const id of a.subarea_ids) parent.set(id, a.area_id);
    }
    return parent;
}

/** Dot colour for a marker type when the icon strip is unavailable. */
export function markerFallbackColor(type: number): string {
    return `hsl(${Math.round((type * 137.508) % 360)}, 75%, 55%)`;
}
