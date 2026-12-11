// Pending map edits drawn live over the map: per-floor canvases at 1 px per
// field in PAINT_CHUNK x PAINT_CHUNK field chunks, placed in world space (the
// viewport's transform scales them and stacks them between the floors' base
// canvases). Pixels are written into each chunk's ImageData and flushed once
// per animation frame.
//
// Void like the client: on the ground floor (the deepest one of a stack) a
// void field shows the base layer's clear colour; on an upper floor it is
// transparent, so the floors below show through. There the colour chunk is
// left transparent and the field is set in the floor's punch chunk, a mask the
// viewport uses to remove that floor's own tile pixels.

import { isVoid, keyX, keyY, type EditEntry } from "./mapEdits";
import { GROUND_FLOOR } from "./minimapMath";

/** Side of a chunk, in fields. */
export const PAINT_CHUNK = 256;

/** A chunk canvas: world top-left field (x, y) of floor z. */
export interface PaintChunk {
    key: string;
    z: number;
    x: number;
    y: number;
    canvas: HTMLCanvasElement;
}

interface ChunkData extends PaintChunk {
    ctx: CanvasRenderingContext2D;
    image: ImageData;
    dirty: boolean;
}

/** Callbacks of a paint layer. */
export interface PaintLayerEvents {
    /** Chunks were created or dropped (not fired on pixel writes). */
    chunksChanged: () => void;
    /** Punch masks changed (pixels flushed, or masks dropped). */
    punchChanged: () => void;
}

const chunkOrigin = (v: number): number => Math.floor(v / PAINT_CHUNK) * PAINT_CHUNK;

export class PaintLayer {
    private colour = new Map<string, ChunkData>();
    private punch = new Map<string, ChunkData>();
    private voidRgb: [number, number, number] = [0, 0, 0];
    private frame = 0;
    private punchDirty = false;
    private readonly events: PaintLayerEvents;

    constructor(events: PaintLayerEvents) {
        this.events = events;
    }

    /** Clear colour (`#rrggbb`) used for void fields of the ground floor; true when it changed. */
    setVoidColor(hex: string): boolean {
        const n = Number.parseInt(hex.slice(1), 16);
        const rgb: [number, number, number] = [(n >> 16) & 0xff, (n >> 8) & 0xff, n & 0xff];
        if (rgb.every((c, i) => c === this.voidRgb[i])) return false;
        this.voidRgb = rgb;
        return true;
    }

    /** Colour chunks of floor `z`. */
    chunksOn(z: number): PaintChunk[] {
        return [...this.colour.values()].filter((c) => c.z === z);
    }

    /** Punch masks of floor `z` (opaque = staged void: the floor's own pixel is removed). */
    punchChunksOn(z: number): PaintChunk[] {
        return [...this.punch.values()].filter((c) => c.z === z);
    }

    /** Floor `z` has staged edits drawn. */
    hasFloor(z: number): boolean {
        for (const c of this.colour.values()) if (c.z === z) return true;
        return false;
    }

    private chunk(map: Map<string, ChunkData>, z: number, cx: number, cy: number): ChunkData | null {
        const key = `${z}:${cx}:${cy}`;
        let c = map.get(key);
        if (!c) {
            const canvas = document.createElement("canvas");
            canvas.width = PAINT_CHUNK;
            canvas.height = PAINT_CHUNK;
            const ctx = canvas.getContext("2d");
            if (!ctx) return null;
            c = { key, z, x: cx, y: cy, canvas, ctx, image: ctx.createImageData(PAINT_CHUNK, PAINT_CHUNK), dirty: false };
            map.set(key, c);
            if (map === this.colour) this.events.chunksChanged();
        }
        return c;
    }

    /**
     * Write the fields of one chunk: `pixel(i)` gives field i's argb (row-major
     * over `w` x `h` fields starting at chunk offset (ox, oy)).
     */
    private writeChunk(z: number, cx: number, cy: number, ox: number, oy: number, w: number, h: number, pixel: (dx: number, dy: number) => number) {
        const c = this.chunk(this.colour, z, cx, cy);
        if (!c) return;
        const upper = z < GROUND_FLOOR;
        const [vr, vg, vb] = this.voidRgb;
        const d = c.image.data;
        let p = upper ? (this.punch.get(c.key) ?? null) : null;
        for (let dy = 0; dy < h; dy++) {
            let o = ((oy + dy) * PAINT_CHUNK + ox) * 4;
            for (let dx = 0; dx < w; dx++, o += 4) {
                const argb = pixel(dx, dy);
                if (!isVoid(argb)) {
                    d[o] = Math.floor(argb / 65536) % 256;
                    d[o + 1] = Math.floor(argb / 256) % 256;
                    d[o + 2] = argb % 256;
                    d[o + 3] = 255;
                    if (p) p.image.data[o + 3] = 0;
                } else if (upper) {
                    d[o + 3] = 0;
                    p ??= this.chunk(this.punch, z, cx, cy);
                    if (p) p.image.data[o + 3] = 255;
                } else {
                    d[o] = vr;
                    d[o + 1] = vg;
                    d[o + 2] = vb;
                    d[o + 3] = 255;
                }
            }
        }
        c.dirty = true;
        if (p) {
            p.dirty = true;
            this.punchDirty = true;
        }
    }

    /** Draw one field (argb). */
    setField(z: number, x: number, y: number, argb: number) {
        const cx = chunkOrigin(x);
        const cy = chunkOrigin(y);
        this.writeChunk(z, cx, cy, x - cx, y - cy, 1, 1, () => argb);
        this.schedule();
    }

    /** Draw a stroke's fields. */
    setFields(z: number, fields: ReadonlyMap<number, number>) {
        for (const [key, argb] of fields) {
            const x = keyX(key);
            const y = keyY(key);
            const cx = chunkOrigin(x);
            const cy = chunkOrigin(y);
            this.writeChunk(z, cx, cy, x - cx, y - cy, 1, 1, () => argb);
        }
        this.schedule();
    }

    /** Draw a `w` x `h` RGBA region (alpha 0 = void) with its top-left at (x, y), one chunk at a time. */
    drawRegion(z: number, x: number, y: number, w: number, h: number, rgba: Uint8ClampedArray) {
        for (let cy = chunkOrigin(y); cy < y + h; cy += PAINT_CHUNK) {
            const y0 = Math.max(y, cy);
            const y1 = Math.min(y + h, cy + PAINT_CHUNK);
            for (let cx = chunkOrigin(x); cx < x + w; cx += PAINT_CHUNK) {
                const x0 = Math.max(x, cx);
                const x1 = Math.min(x + w, cx + PAINT_CHUNK);
                this.writeChunk(z, cx, cy, x0 - cx, y0 - cy, x1 - x0, y1 - y0, (dx, dy) => {
                    const o = ((y0 - y + dy) * w + (x0 - x + dx)) * 4;
                    return rgba[o + 3] === 0 ? 0 : 0xff000000 + rgba[o] * 65536 + rgba[o + 1] * 256 + rgba[o + 2];
                });
            }
        }
        this.schedule();
    }

    /** Drop every chunk and draw `entries` again in order (undo / redo / colour change). */
    rebuild(entries: readonly EditEntry[]) {
        const had = this.colour.size > 0;
        const hadPunch = this.punch.size > 0;
        this.colour = new Map();
        this.punch = new Map();
        for (const e of entries) {
            if (e.kind === "stroke") this.setFields(e.z, e.fields);
            else this.drawRegion(e.dest.z, e.dest.x, e.dest.y, e.src.w, e.src.h, e.pixels);
        }
        if (had && this.colour.size === 0) this.events.chunksChanged();
        if (hadPunch) this.punchDirty = true;
        this.flush();
    }

    clear() {
        this.rebuild([]);
    }

    private schedule() {
        if (this.frame !== 0) return;
        this.frame = requestAnimationFrame(() => {
            this.frame = 0;
            this.flush();
        });
    }

    private flush() {
        for (const map of [this.colour, this.punch]) {
            for (const c of map.values()) {
                if (!c.dirty) continue;
                c.ctx.putImageData(c.image, 0, 0);
                c.dirty = false;
            }
        }
        if (this.punchDirty) {
            this.punchDirty = false;
            this.events.punchChanged();
        }
    }
}
