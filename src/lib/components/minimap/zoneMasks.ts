// Subarea masks (`subarea-<id>-<sha>.bmp.lzma`, floor 7, 1 px per field,
// white = inside): decoded lazily, used for hover hit-testing (like the
// client's QImage::pixel == white test) and drawn tinted as the Areas fill overlay.

import { decodeImage, getTileBmp, type SubareaDto } from '../../../services/minimapService';

export interface ZoneMask {
    subarea: SubareaDto;
    /** 1 = inside (white pixel), row-major `w * h`. */
    inside: Uint8Array;
    w: number;
    h: number;
    /** The mask tinted in the zone colour (transparent outside). */
    tinted: HTMLCanvasElement;
}

/** Stable, well-spread colour per area id (golden-angle hue). */
export function zoneColor(areaId: number): [number, number, number] {
    const hue = (areaId * 137.508) % 360;
    // HSL(hue, 70%, 55%) → RGB
    const s = 0.7;
    const l = 0.55;
    const k = (n: number) => (n + hue / 30) % 12;
    const a = s * Math.min(l, 1 - l);
    const f = (n: number) => l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)));
    return [Math.round(f(0) * 255), Math.round(f(8) * 255), Math.round(f(4) * 255)];
}

async function decodeMask(subarea: SubareaDto, colorId: number): Promise<ZoneMask> {
    const img = await decodeImage(await getTileBmp(subarea.path), 'image/bmp');
    const w = img.width;
    const h = img.height;
    const tinted = document.createElement('canvas');
    tinted.width = w;
    tinted.height = h;
    const ctx = tinted.getContext('2d', { willReadFrequently: true });
    if (!ctx) throw new Error('2D canvas unavailable');
    ctx.drawImage(img, 0, 0);
    const data = ctx.getImageData(0, 0, w, h);
    const px = data.data;
    const inside = new Uint8Array(w * h);
    const [r, g, b] = zoneColor(colorId);
    for (let i = 0; i < inside.length; i++) {
        const o = i * 4;
        const white = px[o + 3] > 0 && px[o] === 255 && px[o + 1] === 255 && px[o + 2] === 255;
        inside[i] = white ? 1 : 0;
        px[o] = r;
        px[o + 1] = g;
        px[o + 2] = b;
        px[o + 3] = white ? 255 : 0;
    }
    ctx.putImageData(data, 0, 0);
    return { subarea, inside, w, h, tinted };
}

/** Lazy cache of decoded masks; `onChange` fires when a mask becomes available. */
export class ZoneMaskCache {
    private readonly masks = new Map<number, ZoneMask>();
    private readonly pending = new Map<number, Promise<ZoneMask | null>>();
    private readonly failed = new Set<number>();
    private readonly parentOf: (id: number) => number;
    private readonly onChange: () => void;

    constructor(parentOf: (id: number) => number, onChange: () => void) {
        this.parentOf = parentOf;
        this.onChange = onChange;
    }

    get(id: number): ZoneMask | undefined {
        return this.masks.get(id);
    }

    /** Decode (once) the mask of a subarea; `null` when its file is missing or broken. */
    load(subarea: SubareaDto): Promise<ZoneMask | null> {
        const id = subarea.area_id;
        const done = this.masks.get(id);
        if (done) return Promise.resolve(done);
        if (!subarea.exists || this.failed.has(id)) return Promise.resolve(null);
        let p = this.pending.get(id);
        if (!p) {
            p = decodeMask(subarea, this.parentOf(id))
                .then((m) => {
                    this.masks.set(id, m);
                    this.onChange();
                    return m;
                })
                .catch((e: unknown) => {
                    console.warn(`subarea ${id} mask:`, e);
                    this.failed.add(id);
                    return null;
                })
                .finally(() => this.pending.delete(id));
            this.pending.set(id, p);
        }
        return p;
    }

    /** Decode every mask in small concurrent batches. */
    async loadAll(subareas: readonly SubareaDto[], isCancelled: () => boolean): Promise<void> {
        const BATCH = 8;
        for (let i = 0; i < subareas.length; i += BATCH) {
            if (isCancelled()) return;
            await Promise.all(subareas.slice(i, i + BATCH).map((s) => this.load(s)));
        }
    }

    /** Subarea whose mask covers floor-7 field (x, y), decoding candidates on demand. */
    async hit(subareas: readonly SubareaDto[], x: number, y: number): Promise<SubareaDto | null> {
        for (const s of subareas) {
            if (x < s.x || y < s.y || x >= s.x + s.fields_w || y >= s.y + s.fields_h) continue;
            const m = await this.load(s);
            if (!m) continue;
            const px = x - s.x;
            const py = y - s.y;
            if (px < m.w && py < m.h && m.inside[py * m.w + px] === 1) return s;
        }
        return null;
    }
}
