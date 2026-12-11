// Pure logic of the Cyclopedia map editor's pending map edits (no DOM, no
// Svelte): the web-safe palette, brush / line / rectangle rasterisation
// clipped to the official grid, the undo/redo history of strokes and region
// imports, and the `minimap_commit_edits` ops built from it.
//
// Colours are `argb` numbers (0xAARRGGBB, always >= 0): alpha 0 = void (no
// minimap data), anything else is an opaque web-safe colour.

import { color8bitToRgb, TIBIA_8BIT_COLOR_COUNT } from "../../../utils/tibia8bit";
import type { EditOp, FieldEdit, SourceRect, TileKind, WorldPos } from "../../../services/minimapService";
import type { FieldPos, WorldRect } from "./minimapMath";

/** The official tile grid (`MapDatSummary.grid`): fields in [origin, end) on floors 0-7. */
export interface GridBounds {
    origin_x: number;
    origin_y: number;
    end_x: number;
    end_y: number;
}

/** Void field (transparent: no minimap data). */
export const VOID_ARGB = 0;
const ALPHA = 0x1000000;
const OPAQUE = 0xff * ALPHA;
/** Highest floor with Map / Surface tiles. */
export const MAX_EDIT_FLOOR = 7;
export const BRUSH_SIZES = [1, 3, 5, 9] as const;
/** Largest rectangle fill (fields): bigger regions go through a region import. */
export const MAX_RECT_FIELDS = 512 * 512;
/** Side, in fields, of one tile slot per file-name scale (512 px / px per field). */
const SLOT_FIELDS: Record<number, number> = { 16: 256, 32: 512, 64: 1024 };
/** Tile sets a commit rewrites (minimap-32 edited, the rest derived), like the backend's `TILE_SETS`. */
export const TILE_SETS: readonly { kind: Exclude<TileKind, "subarea">; scale: number }[] = [
    { kind: "satellite", scale: 16 },
    { kind: "satellite", scale: 32 },
    { kind: "satellite", scale: 64 },
    { kind: "minimap", scale: 32 },
    { kind: "minimap", scale: 64 },
];

// ---- colours ---------------------------------------------------------------------

/** Opaque argb of a 0xRRGGBB colour. */
export const argbOf = (rgb: number): number => OPAQUE + (rgb % ALPHA);
/** 0xRRGGBB part of an argb colour. */
export const rgbOf = (argb: number): number => argb % ALPHA;
export const isVoid = (argb: number): boolean => argb < ALPHA;

export function rgbToHex(rgb: number): string {
    return `#${rgb.toString(16).padStart(6, "0")}`;
}

/** argb of an RGBA pixel: alpha 0 = void, otherwise the opaque colour. */
export function argbOfPixel(r: number, g: number, b: number, a: number): number {
    return a === 0 ? VOID_ARGB : argbOf(r * 65536 + g * 256 + b);
}

/** The 216 web-safe colours (the minimap / `.otmm` 6x6x6 palette) as 0xRRGGBB, palette order. */
export const WEB_SAFE_RGB: readonly number[] = Array.from({ length: TIBIA_8BIT_COLOR_COUNT }, (_, i) => {
    const [r, g, b] = color8bitToRgb(i);
    return r * 65536 + g * 256 + b;
});

const isWebSafeChannel = (c: number): boolean => c % 51 === 0;

/** PNG pixels with less alpha than this import as void (backend `edit.rs` `PNG_ALPHA_THRESHOLD`). */
export const PNG_ALPHA_THRESHOLD = 128;

/**
 * Nearest web-safe value of one 0-255 channel: rounded to the nearest
 * multiple of 51, exactly like the backend's `mapdat::quantize_web_safe`
 * (`(c + 25) / 51 * 51` in integers).
 */
export const quantizeChannel = (c: number): number => Math.floor((c + 25) / 51) * 51;

/** `quantizeChannel` of every byte value. */
const QUANT = Uint8Array.from({ length: 256 }, (_, c) => quantizeChannel(c));

/**
 * The commit rule of a PNG region import, in place on RGBA pixels: alpha
 * below `PNG_ALPHA_THRESHOLD` = void (0, 0, 0, 0), anything else = the
 * nearest web-safe colour, opaque. Returns `rgba`.
 */
export function quantizePngPixels(rgba: Uint8ClampedArray): Uint8ClampedArray {
    for (let i = 0; i + 3 < rgba.length; i += 4) {
        if (rgba[i + 3] < PNG_ALPHA_THRESHOLD) {
            rgba[i] = 0;
            rgba[i + 1] = 0;
            rgba[i + 2] = 0;
            rgba[i + 3] = 0;
        } else {
            rgba[i] = QUANT[rgba[i]];
            rgba[i + 1] = QUANT[rgba[i + 1]];
            rgba[i + 2] = QUANT[rgba[i + 2]];
            rgba[i + 3] = 255;
        }
    }
    return rgba;
}

/**
 * Count the opaque pixels of an RGBA buffer whose colour is exactly web-safe
 * (blended pixels of downscaled tiles are skipped) into `counts` (rgb → count).
 */
export function countWebSafe(rgba: Uint8ClampedArray, counts: Map<number, number>): void {
    for (let i = 0; i + 3 < rgba.length; i += 4) {
        const r = rgba[i];
        const g = rgba[i + 1];
        const b = rgba[i + 2];
        if (rgba[i + 3] !== 255 || !isWebSafeChannel(r) || !isWebSafeChannel(g) || !isWebSafeChannel(b)) continue;
        const rgb = r * 65536 + g * 256 + b;
        counts.set(rgb, (counts.get(rgb) ?? 0) + 1);
    }
}

/** Colours by use, most used first (ties: palette order). */
export function usedColors(counts: ReadonlyMap<number, number>): number[] {
    return [...counts.entries()].sort((a, b) => b[1] - a[1] || a[0] - b[0]).map(([rgb]) => rgb);
}

// ---- grid & rectangles ---------------------------------------------------------------

/** Field key of (x, y) (both < 65536). */
export const fieldKey = (x: number, y: number): number => y * 65536 + x;
export const keyX = (key: number): number => key % 65536;
export const keyY = (key: number): number => Math.floor(key / 65536);

export function inGrid(g: GridBounds, x: number, y: number): boolean {
    return x >= g.origin_x && x < g.end_x && y >= g.origin_y && y < g.end_y;
}

export const isEditFloor = (z: number): boolean => Number.isInteger(z) && z >= 0 && z <= MAX_EDIT_FLOOR;

/** Rectangle spanned by two fields, both included. */
export function rectFromCorners(a: FieldPos, b: FieldPos): WorldRect {
    const x = Math.min(a.x, b.x);
    const y = Math.min(a.y, b.y);
    return { x, y, w: Math.abs(a.x - b.x) + 1, h: Math.abs(a.y - b.y) + 1 };
}

/** Intersection of two rectangles; null when empty. */
export function intersectRect(a: WorldRect, b: WorldRect): WorldRect | null {
    const x0 = Math.max(a.x, b.x);
    const y0 = Math.max(a.y, b.y);
    const x1 = Math.min(a.x + a.w, b.x + b.w);
    const y1 = Math.min(a.y + a.h, b.y + b.h);
    return x1 > x0 && y1 > y0 ? { x: x0, y: y0, w: x1 - x0, h: y1 - y0 } : null;
}

export function gridRect(g: GridBounds): WorldRect {
    return { x: g.origin_x, y: g.origin_y, w: g.end_x - g.origin_x, h: g.end_y - g.origin_y };
}

/** Whether a `w` x `h` region placed at `dest` lies on the grid (floors 0-7), as the backend requires. */
export function destFits(g: GridBounds, dest: WorldPos, w: number, h: number): boolean {
    return isEditFloor(dest.z) && w > 0 && h > 0 && inGrid(g, dest.x, dest.y) && inGrid(g, dest.x + w - 1, dest.y + h - 1);
}

/** Top-left that keeps a `w` x `h` region inside the grid (as far as it fits). */
export function clampDest(g: GridBounds, x: number, y: number, w: number, h: number): FieldPos {
    const cx = Math.max(g.origin_x, Math.min(x, g.end_x - w));
    const cy = Math.max(g.origin_y, Math.min(y, g.end_y - h));
    return { x: cx, y: cy };
}

// ---- rasterisation ------------------------------------------------------------------

/** Square brush of side `size` (odd) centred on (cx, cy), clipped to the grid. */
export function stampBrush(out: Map<number, number>, g: GridBounds, cx: number, cy: number, size: number, argb: number): void {
    const r = Math.floor(size / 2);
    for (let y = cy - r; y <= cy + r; y++) {
        for (let x = cx - r; x <= cx + r; x++) {
            if (inGrid(g, x, y)) out.set(fieldKey(x, y), argb);
        }
    }
}

/** Fields of the line from `a` to `b`, both included (Bresenham, 8-connected). */
export function lineFields(a: FieldPos, b: FieldPos): FieldPos[] {
    const out: FieldPos[] = [];
    let x = a.x;
    let y = a.y;
    const dx = Math.abs(b.x - a.x);
    const dy = -Math.abs(b.y - a.y);
    const sx = a.x < b.x ? 1 : -1;
    const sy = a.y < b.y ? 1 : -1;
    let err = dx + dy;
    for (;;) {
        out.push({ x, y });
        if (x === b.x && y === b.y) return out;
        const e2 = 2 * err;
        if (e2 >= dy) {
            err += dy;
            x += sx;
        }
        if (e2 <= dx) {
            err += dx;
            y += sy;
        }
    }
}

/** Brush stamps along the segment `a` → `b` (no gaps when the pointer moves fast). */
export function stampLine(out: Map<number, number>, g: GridBounds, a: FieldPos, b: FieldPos, size: number, argb: number): void {
    for (const p of lineFields(a, b)) stampBrush(out, g, p.x, p.y, size, argb);
}

/** Every field of `rect` on the grid set to `argb`; returns how many were set. */
export function fillRect(out: Map<number, number>, g: GridBounds, rect: WorldRect, argb: number): number {
    const r = intersectRect(rect, gridRect(g));
    if (!r) return 0;
    for (let y = r.y; y < r.y + r.h; y++) {
        for (let x = r.x; x < r.x + r.w; x++) out.set(fieldKey(x, y), argb);
    }
    return r.w * r.h;
}

// ---- history ----------------------------------------------------------------------

/** One brush stroke / rectangle fill on floor `z` (last write per field). */
export interface StrokeEntry {
    kind: "stroke";
    z: number;
    fields: Map<number, number>;
}

/** A region import: `src` of an `.otmm` floor / a PNG copied (void included) to `dest`. */
export interface ImportEntry {
    kind: "import";
    source: { kind: "otmm" | "png"; path: string };
    src: SourceRect;
    dest: WorldPos;
    /** RGBA of the source region as the commit writes it (`src.w * src.h * 4`, alpha 0 = void). */
    pixels: Uint8ClampedArray;
}

export type EditEntry = StrokeEntry | ImportEntry;

/** Undo/redo stacks: `done` in apply order, `undone` with the next redo last. */
export interface EditHistory {
    done: readonly EditEntry[];
    undone: readonly EditEntry[];
}

export const EMPTY_HISTORY: EditHistory = { done: [], undone: [] };

/** A new edit; it drops the redo stack. Empty strokes are ignored. */
export function pushEdit(h: EditHistory, e: EditEntry): EditHistory {
    if (e.kind === "stroke" && e.fields.size === 0) return h;
    return { done: [...h.done, e], undone: [] };
}

export function undoEdit(h: EditHistory): EditHistory {
    const last = h.done[h.done.length - 1];
    return last ? { done: h.done.slice(0, -1), undone: [...h.undone, last] } : h;
}

export function redoEdit(h: EditHistory): EditHistory {
    const next = h.undone[h.undone.length - 1];
    return next ? { done: [...h.done, next], undone: h.undone.slice(0, -1) } : h;
}

/**
 * Commit ops of the applied edits, in order. Runs of strokes between imports
 * become one `fields` op per floor (ascending) with the last write per field;
 * an import keeps its place, so the backend's "later ops win" matches what
 * was drawn.
 */
export function buildOps(entries: readonly EditEntry[]): EditOp[] {
    const ops: EditOp[] = [];
    let run = new Map<number, Map<number, number>>();
    const flush = () => {
        for (const z of [...run.keys()].sort((a, b) => a - b)) {
            const edits: FieldEdit[] = [];
            for (const [key, argb] of run.get(z) ?? []) edits.push({ x: keyX(key), y: keyY(key), argb });
            ops.push({ kind: "fields", z, edits });
        }
        run = new Map();
    };
    for (const e of entries) {
        if (e.kind === "stroke") {
            let fields = run.get(e.z);
            if (!fields) {
                fields = new Map();
                run.set(e.z, fields);
            }
            for (const [key, argb] of e.fields) fields.set(key, argb);
        } else {
            flush();
            ops.push({ kind: "import", source: { ...e.source }, src: { ...e.src }, dest: { ...e.dest } });
        }
    }
    flush();
    return ops;
}

/** Pending colour of field (x, y, z): the last edit covering it (argb), `undefined` when no edit covers it. */
export function pendingColorAt(entries: readonly EditEntry[], x: number, y: number, z: number): number | undefined {
    for (let i = entries.length - 1; i >= 0; i--) {
        const e = entries[i];
        if (e.kind === "stroke") {
            if (e.z !== z) continue;
            const argb = e.fields.get(fieldKey(x, y));
            if (argb !== undefined) return argb;
            continue;
        }
        const dx = x - e.dest.x;
        const dy = y - e.dest.y;
        if (e.dest.z !== z || dx < 0 || dy < 0 || dx >= e.src.w || dy >= e.src.h) continue;
        const o = (dy * e.src.w + dx) * 4;
        return argbOfPixel(e.pixels[o], e.pixels[o + 1], e.pixels[o + 2], e.pixels[o + 3]);
    }
    return undefined;
}

/** Strokes and imports among the applied edits. */
export function editCounts(entries: readonly EditEntry[]): { strokes: number; imports: number } {
    const imports = entries.filter((e) => e.kind === "import").length;
    return { strokes: entries.length - imports, imports };
}

// ---- tiles a commit rewrites -----------------------------------------------------------

/** One tile slot (world top-left) of a tile set. */
export interface TileSlot {
    kind: Exclude<TileKind, "subarea">;
    scale: number;
    x: number;
    y: number;
    z: number;
}

/** Index of the slot containing coordinate `v` along one axis. */
const slotIndex = (v: number, origin: number, size: number): number => Math.floor((v - origin) / size);

/**
 * Tile slots (every tile set) a commit of `ops` touches: the slots holding an
 * edited field or a part of an import's destination. Sorted by set, floor, y, x.
 */
export function touchedSlots(ops: readonly EditOp[], g: GridBounds): TileSlot[] {
    // Per floor: the touched minimap-32 fields as 256-field cells (the finest slot).
    const cells = new Map<number, Set<number>>();
    const fine = SLOT_FIELDS[16];
    const addCell = (z: number, cx: number, cy: number) => {
        let set = cells.get(z);
        if (!set) {
            set = new Set();
            cells.set(z, set);
        }
        set.add(fieldKey(cx, cy));
    };
    for (const op of ops) {
        if (op.kind === "fields") {
            for (const e of op.edits) {
                if (inGrid(g, e.x, e.y)) addCell(op.z, slotIndex(e.x, g.origin_x, fine), slotIndex(e.y, g.origin_y, fine));
            }
            continue;
        }
        const r = intersectRect({ x: op.dest.x, y: op.dest.y, w: op.src.w, h: op.src.h }, gridRect(g));
        if (!r) continue;
        for (let cy = slotIndex(r.y, g.origin_y, fine); cy <= slotIndex(r.y + r.h - 1, g.origin_y, fine); cy++) {
            for (let cx = slotIndex(r.x, g.origin_x, fine); cx <= slotIndex(r.x + r.w - 1, g.origin_x, fine); cx++) addCell(op.dest.z, cx, cy);
        }
    }
    const out: TileSlot[] = [];
    for (const set of TILE_SETS) {
        const ratio = SLOT_FIELDS[set.scale] / fine;
        const slots = new Map<string, TileSlot>();
        for (const [z, keys] of cells) {
            for (const key of keys) {
                const sx = Math.floor(keyX(key) / ratio);
                const sy = Math.floor(keyY(key) / ratio);
                const size = SLOT_FIELDS[set.scale];
                slots.set(`${z}:${sx}:${sy}`, { ...set, x: g.origin_x + sx * size, y: g.origin_y + sy * size, z });
            }
        }
        out.push(...[...slots.values()].sort((a, b) => a.z - b.z || a.y - b.y || a.x - b.x));
    }
    return out;
}
