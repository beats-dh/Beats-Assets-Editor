<script lang="ts">
    // Centre of the Cyclopedia map screen: world-space pan/zoom, one base layer
    // at a time (map / surface tiles from map.dat, explored PNGs, .otmm
    // preview), the pending paint drawn over it, the overlay canvas, hover
    // inspector and the mode's pointer tools (markers, paint, import
    // placement, labels / NPCs).
    import { untrack } from "svelte";
    import MarkerOverlay from "./MarkerOverlay.svelte";
    import { ZoneMaskCache } from "./zoneMasks";
    import { rectFromCorners } from "./mapEdits";
    import { PAINT_CHUNK } from "./paintLayer";
    import {
        baseSegments,
        buildLabels,
        fieldAt,
        floorShift,
        GROUND_FLOOR,
        layerTileKind,
        parentAreas,
        pxPerField,
        stackedFloors,
        stackZIndex,
        surfaceShift,
        unionRect,
        type BaseLayer,
        type BaseSegment,
        type FieldPos,
        type WorldRect,
    } from "./minimapMath";
    import { minimap } from "../../../stores/minimapState.svelte";
    import { confirmState } from "../../../stores/confirmState.svelte";
    import {
        decodeImage,
        errorMessage,
        getTileBmp,
        isTextInput,
        readClientFile,
        renderOtmm,
        type WorldPos,
    } from "../../../services/minimapService";
    import { translate, type TranslationKey } from "../../../i18n";

    const MAX_CANVAS = 8192; // browser-safe upper bound per dimension
    const EXPLORED_CHUNK = 256; // fields per Minimap_Color PNG side
    const BATCH = 8; // concurrent tile decodes
    const WHEEL_ZOOM_SPEED = 0.002; // per wheel px (100px notch ≈ 1.22x)
    const CLICK_SLOP = 4; // px of movement before a press becomes a drag
    const SCALE_SWITCH_DELAY = 200; // ms: auto scale re-render once zooming settles
    const OTMM_MAX_DIM = 4096;
    /** Pixels over all base canvases of one render (stacks split by staged edits share it). */
    const BASE_PIXEL_BUDGET = 64 * 1024 * 1024;

    /** Client clear colours per base layer. */
    const LAYER_BACKGROUND: Record<BaseLayer, string> = {
        surface: "#274CA5",
        map: "#336699",
        explored: "#000000",
        otmm: "#000000",
    };

    let viewport = $state<HTMLDivElement | null>(null);
    let host = $state<HTMLDivElement | null>(null);
    let overlay = $state<ReturnType<typeof MarkerOverlay> | null>(null);

    let layer = $derived(minimap.effectiveBase);
    let activeScale = $derived(minimap.activeScale);
    let progress = $state("");
    /** i18n key of the "nothing here" message; `emptyAfterLoad` hides it until the data has loaded. */
    let emptyKey = $state<TranslationKey | "">("");
    let emptyAfterLoad = $state(false);
    let emptyText = $derived(emptyKey && (!emptyAfterLoad || minimap.dataLoaded) ? translate(emptyKey) : "");

    function setEmpty(key: TranslationKey | "", afterLoad = false) {
        emptyKey = key;
        emptyAfterLoad = afterLoad;
    }

    // ---- whole-map extent (what Fit frames) ----------------------------------
    let dataExtent = $derived.by<WorldRect | null>(() => {
        const b = minimap.mapdat?.bounds;
        if (b?.top_left && b.bottom_right) {
            return {
                x: b.top_left.x,
                y: b.top_left.y,
                w: b.bottom_right.x - b.top_left.x + 1,
                h: b.bottom_right.y - b.top_left.y + 1,
            };
        }
        return (
            unionRect(minimap.tiles.map((t) => ({ x: t.x, y: t.y, w: t.fields_w, h: t.fields_h }))) ??
            unionRect(minimap.explored.map((c) => ({ x: c.x, y: c.y, w: EXPLORED_CHUNK, h: EXPLORED_CHUNK })))
        );
    });

    // ---- base layer rendering ----------------------------------------------------
    // One render = a set of base canvases (see baseSegments): the stacked floors
    // are split at each floor with staged edits so those edits sit between the
    // floors like the client draws them. All canvases of a set share one extent
    // and resolution.
    interface TileJob {
        /** Floor whose tiles this job draws. */
        floor: number;
        x: number;
        y: number;
        /** Declared size in fields (the bitmap is cropped to it, never stretched). */
        fw: number;
        fh: number;
        load: () => Promise<HTMLImageElement>;
    }

    interface SegmentCanvas {
        seg: BaseSegment;
        canvas: HTMLCanvasElement;
        ctx: CanvasRenderingContext2D;
        /** Punched segments: the tiles as loaded (the visible canvas = this minus the punch masks). */
        pristine: CanvasRenderingContext2D | null;
    }

    interface RenderSet {
        el: HTMLDivElement;
        ext: WorldRect;
        /** Canvas px per field. */
        k: number;
        viewFloor: number;
        segments: SegmentCanvas[];
    }

    let renderToken = 0;
    let scaleTimer: ReturnType<typeof setTimeout> | undefined;
    /** Scale-only re-render waiting for the zoom to settle (re-armed per zoom step). */
    let pendingScaleRender: (() => void) | null = null;
    let lastRender: { layer: BaseLayer; floor: number; data: unknown; painted: string } | null = null;
    /** Render sets in the DOM; `committed` = the last fully drawn one (kept on screen while a replacement renders). */
    const sets = new Set<RenderSet>();
    let committed: RenderSet | null = null;

    function cancelRender() {
        renderToken++;
        clearTimeout(scaleTimer);
        pendingScaleRender = null;
    }

    function armScaleRender() {
        clearTimeout(scaleTimer);
        const run = pendingScaleRender;
        if (!run) return;
        scaleTimer = setTimeout(() => {
            pendingScaleRender = null;
            run();
        }, SCALE_SWITCH_DELAY);
    }

    /** Remove every render set except `keep`. */
    function clearCanvases(keep: RenderSet | null = null) {
        for (const s of [...sets]) {
            if (s === keep) continue;
            s.el.remove();
            sets.delete(s);
        }
    }

    function jobsFor(lyr: BaseLayer, floor: number, scale: number | null): { jobs: TileJob[]; ppf: number } {
        if (lyr === "explored") {
            const path = minimap.tibiaPath;
            return {
                ppf: 1,
                jobs: minimap.explored
                    .filter((c) => c.z === floor)
                    .map((c) => ({
                        floor,
                        x: c.x,
                        y: c.y,
                        fw: EXPLORED_CHUNK,
                        fh: EXPLORED_CHUNK,
                        load: async () => decodeImage(await readClientFile(path, c.path), "image/png"),
                    })),
            };
        }
        const kind = layerTileKind(lyr);
        if (scale === null || kind === null) return { jobs: [], ppf: 1 };
        // Floors 7..z deepest first, each shifted by (d - z) fields like the
        // client, so the opaque floor 7 shows under the sparse upper floors.
        const jobs: TileJob[] = [];
        for (const d of stackedFloors(lyr, floor)) {
            const shift = floorShift(d, floor);
            for (const t of minimap.tiles) {
                if (t.kind !== kind || t.z !== d || t.scale !== scale || !t.exists) continue;
                jobs.push({
                    floor: d,
                    x: t.x + shift,
                    y: t.y + shift,
                    fw: t.fields_w,
                    fh: t.fields_h,
                    load: async () => decodeImage(await getTileBmp(t.path), "image/bmp"),
                });
            }
        }
        return { ppf: pxPerField(scale), jobs };
    }

    /** Stacked floors of `lyr` with staged edits drawn (none for explored / .otmm). */
    function paintedFloors(lyr: BaseLayer, floor: number): number[] {
        return layerTileKind(lyr) === null ? [] : stackedFloors(lyr, floor).filter((d) => minimap.paint.hasFloor(d));
    }

    function newCanvas(ext: WorldRect, w: number, h: number): { canvas: HTMLCanvasElement; ctx: CanvasRenderingContext2D } | null {
        const canvas = document.createElement("canvas");
        canvas.width = w;
        canvas.height = h;
        canvas.dataset.bitmapPerField = String(w / ext.w);
        Object.assign(canvas.style, { left: `${ext.x}px`, top: `${ext.y}px`, width: `${ext.w}px`, height: `${ext.h}px` });
        const ctx = canvas.getContext("2d");
        if (!ctx) return null;
        ctx.imageSmoothingEnabled = false;
        return { canvas, ctx };
    }

    /** Visible canvas of a punched segment: its tiles minus the floor's punch masks. */
    function composePunched(set: RenderSet, sc: SegmentCanvas) {
        const src = sc.pristine;
        if (!src) return;
        const { ctx, canvas } = sc;
        ctx.globalCompositeOperation = "source-over";
        ctx.clearRect(0, 0, canvas.width, canvas.height);
        ctx.drawImage(src.canvas, 0, 0);
        const masks = minimap.paint.punchChunksOn(sc.seg.top);
        if (masks.length === 0) return;
        const shift = floorShift(sc.seg.top, set.viewFloor);
        const side = PAINT_CHUNK * set.k;
        ctx.globalCompositeOperation = "destination-out";
        for (const m of masks) ctx.drawImage(m.canvas, (m.x + shift - set.ext.x) * set.k, (m.y + shift - set.ext.y) * set.k, side, side);
        ctx.globalCompositeOperation = "source-over";
    }

    /** Build the (empty) canvases of a render set; null when a canvas context is unavailable. */
    function createSet(ext: WorldRect, ppf: number, segs: BaseSegment[], viewFloor: number): RenderSet | null {
        const count = segs.length + segs.filter((s) => s.punch).length;
        // Downscale so each canvas fits the browser limit and the set fits the pixel budget.
        const full = ext.w * ppf * ext.h * ppf * count;
        const ds = Math.min(1, MAX_CANVAS / (ext.w * ppf), MAX_CANVAS / (ext.h * ppf), Math.sqrt(BASE_PIXEL_BUDGET / full));
        const w = Math.max(1, Math.round(ext.w * ppf * ds));
        const h = Math.max(1, Math.round(ext.h * ppf * ds));
        const el = document.createElement("div");
        Object.assign(el.style, { position: "absolute", left: "0", top: "0" });
        const segments: SegmentCanvas[] = [];
        for (const seg of segs) {
            const vis = newCanvas(ext, w, h);
            const pristine = seg.punch ? newCanvas(ext, w, h) : null;
            if (!vis || (seg.punch && !pristine)) return null;
            vis.canvas.style.zIndex = String(stackZIndex(seg.top, false));
            applySmoothing(vis.canvas);
            el.appendChild(vis.canvas);
            segments.push({ seg, canvas: vis.canvas, ctx: vis.ctx, pristine: pristine?.ctx ?? null });
        }
        return { el, ext, k: ppf * ds, viewFloor, segments };
    }

    /**
     * Draw `jobs` into a new render set covering their union, progressively in
     * small concurrent batches. `keepOld` leaves the previous set on screen
     * (the new one hidden) until this one finishes; otherwise it goes at once.
     */
    async function renderJobs(jobs: TileJob[], ppf: number, keepOld: boolean, segs: BaseSegment[], viewFloor: number) {
        const token = ++renderToken;
        const ext = unionRect(jobs.map((j) => ({ x: j.x, y: j.y, w: j.fw, h: j.fh })));
        const set = host && ext ? createSet(ext, ppf, segs, viewFloor) : null;
        if (!host || !ext || !set) {
            clearCanvases();
            committed = null;
            progress = "";
            // Nothing to draw (shown once the data finished loading).
            setEmpty(layer === "explored" ? "minimap.empty.explored" : "minimap.empty.layer", true);
            return;
        }
        setEmpty("");
        // Keep only the last finished set under a re-render (cancelled
        // in-flight sets go now), nothing otherwise.
        const keep = keepOld ? committed : null;
        clearCanvases(keep);
        if (!keep) committed = null;
        if (keep) set.el.style.visibility = "hidden";
        host.appendChild(set.el);
        sets.add(set);
        const byFloor = new Map<number, SegmentCanvas>();
        for (const sc of set.segments) for (const f of sc.seg.floors) byFloor.set(f, sc);

        let failed = 0;
        let lastError = "";
        let done = 0;
        for (let i = 0; i < jobs.length; i += BATCH) {
            const slice = jobs.slice(i, i + BATCH);
            const results = await Promise.allSettled(slice.map((j) => j.load()));
            if (token !== renderToken) return; // floor / layer / scale / edited floors changed
            results.forEach((r, n) => {
                if (r.status === "rejected") {
                    failed++;
                    lastError = errorMessage(r.reason);
                    return;
                }
                const j = slice[n];
                const sc = byFloor.get(j.floor);
                if (!sc) return;
                const img = r.value;
                const sw = Math.min(img.width, Math.round(j.fw * ppf));
                const sh = Math.min(img.height, Math.round(j.fh * ppf));
                const k = set.k;
                (sc.pristine ?? sc.ctx).drawImage(img, 0, 0, sw, sh, (j.x - ext.x) * k, (j.y - ext.y) * k, (sw / ppf) * k, (sh / ppf) * k);
            });
            for (const sc of set.segments) composePunched(set, sc);
            done += slice.length;
            progress = translate("minimap.status.rendering", { done, total: jobs.length });
        }
        clearCanvases(set);
        set.el.style.visibility = "";
        committed = set;
        progress =
            failed > 0
                ? translate("minimap.status.tilesFailed", { count: jobs.length, failed, error: lastError })
                : translate("minimap.status.tiles", { count: jobs.length });
    }

    function startRender(lyr: BaseLayer, floor: number, scale: number | null, keepOld: boolean) {
        const { jobs, ppf } = jobsFor(lyr, floor, scale);
        const segs = baseSegments(stackedFloors(lyr, floor), new Set(paintedFloors(lyr, floor)));
        void renderJobs(jobs, ppf, keepOld, segs, floor);
    }

    /** Stacked floors with staged edits, as a key: a change re-splits the base canvases. */
    let paintedKey = $derived.by(() => {
        void minimap.paintChunksVersion;
        return paintedFloors(layer, minimap.floor).join(",");
    });

    // Re-render on layer / floor / data change at once, and when the floors
    // with staged edits change (keeping the old set until the new one is
    // drawn). On a scale-only change (auto scale while zooming) wait until no
    // zoom step happened for SCALE_SWITCH_DELAY and keep the old bitmap on
    // screen meanwhile. The world frame is shared, so the view stays.
    $effect(() => {
        const lyr = layer;
        const floor = minimap.floor;
        const scale = activeScale;
        const data = lyr === "explored" ? minimap.explored : minimap.tiles;
        const painted = paintedKey;
        if (!host) return;
        untrack(() => {
            cancelRender();
            if (lyr === "otmm") {
                clearCanvases();
                committed = null;
                lastRender = null;
                progress = "";
                setEmpty("");
                return;
            }
            const sameView = lastRender?.layer === lyr && lastRender.floor === floor && lastRender.data === data;
            const scaleOnly = sameView && lastRender?.painted === painted;
            lastRender = { layer: lyr, floor, data, painted };
            if (scaleOnly) {
                pendingScaleRender = () => startRender(lyr, floor, scale, true);
                armScaleRender();
            } else {
                startRender(lyr, floor, scale, sameView);
            }
        });
    });

    // Staged void changed: recompose the punched canvases on screen.
    $effect(() => {
        void minimap.paintPunchVersion;
        untrack(() => {
            for (const s of sets) for (const sc of s.segments) composePunched(s, sc);
        });
    });

    // Every zoom step postpones a pending scale switch.
    $effect(() => {
        void minimap.zoom;
        untrack(armScaleRender);
    });

    /** Nearest-neighbour once a bitmap px covers >= 1 device px; smooth when shrinking. */
    function applySmoothing(c: HTMLCanvasElement) {
        const perField = Number(c.dataset.bitmapPerField ?? "1");
        const pixelated = (minimap.zoom / perField) * (globalThis.devicePixelRatio || 1) >= 1;
        c.style.imageRendering = pixelated ? "pixelated" : "auto";
    }

    $effect(() => {
        void minimap.zoom;
        for (const s of sets) for (const sc of s.segments) applySmoothing(sc.canvas);
    });

    // ---- .otmm preview --------------------------------------------------------
    let otmmImg = $state<string | null>(null);
    let otmmExtent = $state<WorldRect | null>(null);
    let otmmBitmapPerField = $state(1);
    /** File `otmmExtent` belongs to: a new file must not be framed with the old extent. */
    let otmmExtentPath: string | null = null;
    let otmmToken = 0;

    async function renderOtmmFloor(path: string, floor: number) {
        const token = ++otmmToken;
        otmmImg = null;
        if (!minimap.otmmFloors.some((f) => f.floor === floor)) {
            progress = "";
            setEmpty("minimap.empty.otmmFloor");
            return;
        }
        setEmpty("");
        progress = translate("minimap.status.renderingFloor");
        try {
            const r = await renderOtmm(path, floor, OTMM_MAX_DIM);
            if (token !== otmmToken) return;
            // The PNG is downscaled by r.scale: pixel 0 = world (min_x, min_y).
            const s = r.scale > 0 ? r.scale : 1;
            otmmExtent = { x: r.min_x, y: r.min_y, w: r.width / s, h: r.height / s };
            otmmExtentPath = path;
            otmmBitmapPerField = s;
            otmmImg = `data:image/png;base64,${r.image_base64}`;
            progress = "";
        } catch (e) {
            if (token === otmmToken) progress = errorMessage(e);
        }
    }

    $effect(() => {
        const path = minimap.otmmPath;
        const floor = minimap.floor;
        if (layer !== "otmm") {
            otmmToken++;
            return;
        }
        if (!path) {
            otmmImg = null;
            setEmpty("minimap.empty.otmm");
            return;
        }
        untrack(() => {
            if (path !== otmmExtentPath) otmmExtent = null; // Fit waits for this file's extent
            void renderOtmmFloor(path, floor);
        });
    });

    let otmmPixelated = $derived((minimap.zoom / otmmBitmapPerField) * (globalThis.devicePixelRatio || 1) >= 1);

    // ---- pending map edits (paint overlay) -----------------------------------------
    // Void fields of the ground floor are drawn in the layer's clear colour
    // (upper floors punch their own pixels instead, see composePunched).
    $effect(() => {
        const lyr = layer;
        if (lyr === "map" || lyr === "surface") untrack(() => minimap.setPaintVoidColor(LAYER_BACKGROUND[lyr]));
    });

    /** Paint chunks of the stacked floors, shifted like their tiles and stacked right above their floor. */
    let paintChunks = $derived.by(() => {
        void minimap.paintChunksVersion;
        const lyr = layer;
        const z = minimap.floor;
        if (layerTileKind(lyr) === null) return [];
        return stackedFloors(lyr, z).flatMap((d) => minimap.paint.chunksOn(d).map((chunk) => ({ chunk, shift: floorShift(d, z), zIndex: stackZIndex(d, true) })));
    });

    /** Mount a paint chunk canvas into its world-space box. */
    function mountCanvas(node: HTMLElement, canvas: HTMLCanvasElement) {
        node.appendChild(canvas);
        return {
            update(next: HTMLCanvasElement) {
                node.replaceChildren(next);
            },
            destroy() {
                node.replaceChildren();
            },
        };
    }

    // ---- fit -------------------------------------------------------------------
    $effect(() => {
        minimap.fitExtent = layer === "otmm" ? otmmExtent : dataExtent;
    });

    $effect(() => {
        const ext = minimap.fitExtent;
        if (!minimap.needsFit || !ext || minimap.viewW <= 0 || minimap.viewH <= 0) return;
        untrack(() => {
            minimap.needsFit = false;
            minimap.fitView();
        });
    });

    // ---- zones (subarea masks) ---------------------------------------------------
    let masksVersion = $state(0);
    let masks = $derived.by(() => {
        const md = minimap.mapdat;
        if (!md) return null;
        const parent = parentAreas(md.areas);
        return new ZoneMaskCache(
            (id) => parent.get(id) ?? id,
            () => masksVersion++,
        );
    });
    // Zone names follow the staged area edits.
    let areaById = $derived(new Map(minimap.areas.map((a) => [a.area_id, a])));
    let parentOf = $derived(parentAreas(minimap.areas));

    /** Captions as drawn (automatic positions included). */
    function labelsNow() {
        return buildLabels(minimap.areas, minimap.mapdat?.subareas ?? []);
    }

    // The area picked in the Areas list: decode its masks so it can be highlighted.
    $effect(() => {
        const cache = masks;
        const zone = minimap.selectedZone;
        const subareas = minimap.mapdat?.subareas ?? [];
        if (!cache || !zone) return;
        const ids = new Set(zone.ids);
        for (const s of subareas) if (ids.has(s.area_id)) void cache.load(s);
    });

    // Areas fill overlay on: decode every mask in the background (once).
    $effect(() => {
        const cache = masks;
        const subareas = minimap.mapdat?.subareas ?? [];
        if (!cache || !minimap.overlays.zones || surfaceShift(minimap.floor) === null) return;
        let cancelled = false;
        void cache.loadAll(subareas, () => cancelled);
        return () => {
            cancelled = true;
        };
    });

    // ---- hover inspector ----------------------------------------------------------
    let hoverMarkerId = $state<number | null>(null);
    let tooltip = $state<{ x: number; y: number; text: string } | null>(null);
    let tooltipH = $state(0);
    let statusH = $state(0);
    /** Below the cursor, flipped above it when it would run under the status bar. */
    let tooltipTop = $derived.by(() => {
        if (!tooltip) return 0;
        const below = tooltip.y + 14;
        return below + tooltipH > minimap.viewH - statusH ? Math.max(0, tooltip.y - 8 - tooltipH) : below;
    });
    let hoverSeq = 0;
    /** Last pointer position over the map (re-inspected when the floor changes). */
    let lastPointer: { sx: number; sy: number } | null = null;

    function zoneName(subareaId: number): string {
        const sub = areaById.get(subareaId)?.name ?? `#${subareaId}`;
        const parentId = parentOf.get(subareaId);
        const parent = parentId === undefined ? undefined : areaById.get(parentId)?.name;
        return parent && parent !== sub ? `${parent} › ${sub}` : sub;
    }

    function updateHover(sx: number, sy: number) {
        lastPointer = { sx, sy };
        const f = fieldAt(minimap.view, sx, sy);
        const z = minimap.floor;
        const marker = overlay?.hitMarker(sx, sy) ?? null;
        const npc = marker ? null : (overlay?.hitNpc(sx, sy) ?? null);
        hoverMarkerId = marker?.id ?? null;
        hoverNpcId = npc?.id ?? null;
        hoverLabelId = minimap.mode === "areas" && !npc ? (overlay?.hitLabel(sx, sy) ?? null) : null;
        if (marker) {
            tooltip = { x: sx, y: sy, text: marker.description || translate("minimap.marker.noDescription") };
        } else if (npc) {
            tooltip = { x: sx, y: sy, text: npc.name };
        } else {
            tooltip = null;
        }

        const prev = minimap.hover;
        const same = prev?.x === f.x && prev.y === f.y && prev.z === z;
        if (same) return;
        minimap.hover = { x: f.x, y: f.y, z, area: null };
        // Zones are floor-7 masks, shown on floors 0-7 shifted by (7 - z).
        const shift = surfaceShift(z);
        const cache = masks;
        const md = minimap.mapdat;
        const seq = ++hoverSeq;
        if (shift === null || !cache || !md) {
            minimap.hoverZoneId = null;
            return;
        }
        void cache.hit(md.subareas, f.x - shift, f.y - shift).then((s) => {
            if (seq !== hoverSeq) return;
            minimap.hoverZoneId = s?.area_id ?? null;
            if (s && minimap.hover) minimap.hover = { ...minimap.hover, area: zoneName(s.area_id) };
        });
    }

    function clearHover() {
        lastPointer = null;
        hoverSeq++;
        hoverMarkerId = null;
        hoverNpcId = null;
        hoverLabelId = null;
        minimap.hoverZoneId = null;
        tooltip = null;
        minimap.hover = null;
    }

    // A floor change re-inspects the field under a still pointer.
    $effect(() => {
        void minimap.floor;
        untrack(() => {
            if (lastPointer) updateHover(lastPointer.sx, lastPointer.sy);
        });
    });

    // ---- pointer: pan, select, markers, paint, import placement, labels / NPCs ------
    /**
     * What a left press does: `pan` (a click without movement runs the mode's
     * click action), drag a marker / label / NPC, paint a stroke, drag a fill
     * rectangle, select the import source region or move the import.
     */
    type PressAction = "pan" | "marker" | "stroke" | "rect" | "importSrc" | "importDest" | "label" | "npc";
    interface Press {
        id: number;
        button: number;
        startX: number;
        startY: number;
        lastX: number;
        lastY: number;
        moved: boolean;
        action: PressAction;
        /** Marker / area / NPC being dragged. */
        targetId: number | null;
        /** Grab offset in fields (target position - field under the pointer). */
        grabDX: number;
        grabDY: number;
        /** Field under the pointer at the press, and the last one handled. */
        startField: FieldPos;
        lastField: FieldPos;
        /** Import destination at the press. */
        destStart: WorldPos | null;
    }
    let press: Press | null = null;
    let panning = $state(false);
    let draggingMarker = $state(false);
    let spaceDown = $state(false);
    /** The pointer is over the map (Space pans only then; elsewhere it activates the focused control). */
    let pointerInside = false;
    let hoverLabelId = $state<number | null>(null);
    let hoverNpcId = $state<number | null>(null);

    function local(e: PointerEvent | WheelEvent): { sx: number; sy: number } {
        const rect = viewport?.getBoundingClientRect();
        return { sx: e.clientX - (rect?.left ?? 0), sy: e.clientY - (rect?.top ?? 0) };
    }

    /** Floor-7 field (labels) under a field of the viewed floor. */
    function toSurface(f: FieldPos): FieldPos {
        const shift = surfaceShift(minimap.floor) ?? 0;
        return { x: f.x - shift, y: f.y - shift };
    }

    /** World fields are unsigned (the backend reads them as u32). */
    const nonNegative = (f: FieldPos): FieldPos => ({ x: Math.max(0, f.x), y: Math.max(0, f.y) });

    function grab(p: Press, id: number, x: number, y: number, f: FieldPos) {
        p.targetId = id;
        p.grabDX = x - f.x;
        p.grabDY = y - f.y;
    }

    /** Paint mode: the left-press action of the active tool / import stage. */
    function paintAction(p: Press, f: FieldPos): PressAction {
        const draft = minimap.importDraft;
        if (draft?.stage === "source") {
            const at = nonNegative(f);
            minimap.setImportDraft({ ...draft, src: rectFromCorners(at, at) });
            return "importSrc";
        }
        if (draft?.stage === "dest") {
            p.destStart = draft.dest;
            return "importDest";
        }
        if (!minimap.canPaint) return "pan";
        if (minimap.paintTool === "brush" || minimap.paintTool === "eraser") {
            minimap.beginStroke(f);
            return "stroke";
        }
        if (minimap.paintTool === "rect") {
            minimap.beginRect(f);
            return "rect";
        }
        return "pan"; // eyedropper: picks on click
    }

    /** Areas mode: drag an NPC or a label caption, else pan / click. */
    function areasAction(p: Press, sx: number, sy: number, f: FieldPos): PressAction {
        const npc = overlay?.hitNpc(sx, sy) ?? null;
        if (npc) {
            grab(p, npc.id, npc.x, npc.y, f);
            minimap.selectedNpcId = npc.id;
            return "npc";
        }
        const areaId = surfaceShift(minimap.floor) === null || !minimap.overlays.labels ? null : (overlay?.hitLabel(sx, sy) ?? null);
        if (areaId !== null) {
            // A caption without a stored position starts from its automatic one.
            const pos = minimap.areas.find((a) => a.area_id === areaId)?.label ?? labelsNow().find((l) => l.id === areaId);
            const s = toSurface(f);
            grab(p, areaId, pos?.x ?? s.x, pos?.y ?? s.y, s);
            minimap.selectedAreaId = areaId;
            return "label";
        }
        return "pan";
    }

    function leftAction(p: Press, sx: number, sy: number, f: FieldPos): PressAction {
        if (minimap.busy !== "") return "pan";
        if (minimap.mode === "markers") {
            const hit = overlay?.hitMarker(sx, sy) ?? null;
            if (!hit) return "pan";
            grab(p, hit.id, hit.x, hit.y, f);
            minimap.select(hit.id);
            return "marker";
        }
        if (minimap.mode === "paint") return paintAction(p, f);
        if (minimap.mode === "areas") return areasAction(p, sx, sy, f);
        return "pan";
    }

    function onPointerDown(e: PointerEvent) {
        if (e.button !== 0 && e.button !== 1) return; // left / middle
        e.preventDefault(); // no selection, native image drag or autoscroll
        (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
        const { sx, sy } = local(e);
        const f = fieldAt(minimap.view, sx, sy);
        const p: Press = {
            id: e.pointerId,
            button: e.button,
            startX: e.clientX,
            startY: e.clientY,
            lastX: e.clientX,
            lastY: e.clientY,
            moved: false,
            action: "pan",
            targetId: null,
            grabDX: 0,
            grabDY: 0,
            startField: f,
            lastField: f,
            destStart: null,
        };
        // Middle button / Space + left always pan.
        if (e.button === 0 && !spaceDown) p.action = leftAction(p, sx, sy, f);
        press = p;
    }

    /** Field-snapped drags (no click slop): stroke, rectangle, import source. */
    function fieldDrag(p: Press, f: FieldPos) {
        if (f.x === p.lastField.x && f.y === p.lastField.y) return;
        p.lastField = f;
        if (p.action === "stroke") minimap.extendStroke(f);
        else if (p.action === "rect") minimap.moveRect(f);
        else {
            const draft = minimap.importDraft;
            if (draft?.stage === "source") minimap.setImportDraft({ ...draft, src: rectFromCorners(nonNegative(p.startField), nonNegative(f)) });
        }
    }

    /** Drags that start after the click slop: move a marker / label / NPC / the import. */
    function moveDrag(p: Press, f: FieldPos) {
        const id = p.targetId;
        if (p.action === "importDest") {
            const draft = minimap.importDraft;
            const from = p.destStart;
            if (draft?.stage !== "dest" || !from) return;
            const x = from.x + f.x - p.startField.x;
            const y = from.y + f.y - p.startField.y;
            if (draft.dest?.x !== x || draft.dest.y !== y) minimap.setImportDraft({ ...draft, dest: { x, y, z: from.z } });
            return;
        }
        if (id === null) return;
        if (p.action === "marker") {
            // Snap to fields; the marker keeps its grab offset under the cursor.
            draggingMarker = true;
            const x = f.x + p.grabDX;
            const y = f.y + p.grabDY;
            const m = minimap.selected;
            if (m && (m.x !== x || m.y !== y) && x >= 0 && y >= 0) minimap.updateMarker(id, { x, y });
        } else if (p.action === "npc") {
            draggingMarker = true;
            const x = f.x + p.grabDX;
            const y = f.y + p.grabDY;
            const n = minimap.npcs.find((v) => v.id === id);
            if (n && (n.x !== x || n.y !== y) && x >= 0 && y >= 0) minimap.updateNpc(id, { x, y });
        } else if (p.action === "label") {
            draggingMarker = true;
            const s = toSurface(f);
            const x = s.x + p.grabDX;
            const y = s.y + p.grabDY;
            const a = minimap.areas.find((v) => v.area_id === id);
            if (a && (a.label?.x !== x || a.label.y !== y) && x >= 0 && y >= 0) minimap.updateArea(id, { label: { x, y, z: a.label?.z ?? GROUND_FLOOR } });
        }
    }

    function onPointerMove(e: PointerEvent) {
        pointerInside = true;
        const { sx, sy } = local(e);
        const p = press;
        if (!p || e.pointerId !== p.id) {
            updateHover(sx, sy);
            return;
        }
        const f = fieldAt(minimap.view, sx, sy);
        if (p.action === "stroke" || p.action === "rect" || p.action === "importSrc") {
            fieldDrag(p, f);
            updateHover(sx, sy);
            return;
        }
        if (!p.moved && Math.hypot(e.clientX - p.startX, e.clientY - p.startY) < CLICK_SLOP) return;
        p.moved = true;
        if (p.action === "pan") {
            panning = true;
            minimap.panX += e.clientX - p.lastX;
            minimap.panY += e.clientY - p.lastY;
        } else {
            moveDrag(p, f);
            updateHover(sx, sy);
        }
        p.lastX = e.clientX;
        p.lastY = e.clientY;
    }

    /** Finish the press: a stroke / rectangle is applied, a click runs the mode's click action. */
    function onPointerUp(e: PointerEvent) {
        const p = press;
        if (!p || e.pointerId !== p.id) return;
        endPress();
        const { sx, sy } = local(e);
        if (p.action === "stroke") minimap.endStroke();
        else if (p.action === "rect") minimap.endRect();
        else if (p.action === "importDest" && !p.moved) placeImport(fieldAt(minimap.view, sx, sy));
        else if (p.action === "pan" && !p.moved && p.button === 0 && !spaceDown) handleClick(sx, sy);
    }

    /** Pointer lost mid-press: keep the stroke painted so far, drop a rectangle. */
    function cancelPress() {
        const p = press;
        endPress();
        if (p?.action === "stroke") minimap.endStroke();
        else if (p?.action === "rect") minimap.rectDraft = null;
    }

    function endPress() {
        press = null;
        panning = false;
        draggingMarker = false;
    }

    /** A click places the import's top-left on the clicked field. */
    function placeImport(f: FieldPos) {
        const draft = minimap.importDraft;
        if (draft?.stage === "dest" && draft.dest) minimap.setImportDraft({ ...draft, dest: { x: f.x, y: f.y, z: draft.dest.z } });
    }

    /** Areas mode: a new NPC on the clicked field, in the subarea whose zone covers it. */
    function addNpcAt(f: FieldPos) {
        const z = minimap.floor;
        const id = minimap.addNpc(f.x, f.y, z, null);
        minimap.addingNpc = false;
        const shift = surfaceShift(z);
        const cache = masks;
        const md = minimap.mapdat;
        if (shift === null || !cache || !md) return;
        void cache.hit(md.subareas, f.x - shift, f.y - shift).then((s) => {
            if (s && minimap.areas.some((a) => a.area_id === s.area_id)) minimap.updateNpc(id, { subarea_id: s.area_id });
        });
    }

    function handleClick(sx: number, sy: number) {
        const f = fieldAt(minimap.view, sx, sy);
        if ((minimap.mode === "paint" || minimap.mode === "areas") && minimap.busy !== "") return; // a map write reloads the map
        if (minimap.mode === "paint") {
            if (minimap.paintTool === "picker" && !minimap.importDraft) void minimap.pickColor(f);
            return;
        }
        if (minimap.mode === "areas") {
            if (minimap.addingNpc && f.x >= 0 && f.y >= 0) {
                addNpcAt(f);
            } else {
                minimap.selectedNpcId = null;
                minimap.selectedAreaId = null;
            }
            return;
        }
        const hit = overlay?.hitMarker(sx, sy) ?? null;
        if (hit) {
            minimap.select(hit.id);
            return;
        }
        if (minimap.mode !== "markers") {
            minimap.select(null);
            minimap.selectedAreaId = null; // a click on the map also drops the zone highlight
            return;
        }
        if (f.x < 0 || f.y < 0) return;
        minimap.addMarker(f.x, f.y, minimap.floor);
        updateHover(sx, sy);
    }

    /** Space held with the pointer over the map (outside text fields, no confirmation open) turns a left drag into a pan. */
    function onKeyDown(e: KeyboardEvent) {
        if (e.code !== "Space" || !pointerInside || isTextInput(e.target) || confirmState.options) return;
        if (minimap.mode === "paint" || minimap.mode === "areas") {
            e.preventDefault(); // no page / button activation
            spaceDown = true;
        }
    }

    function onKeyUp(e: KeyboardEvent) {
        if (e.code === "Space") spaceDown = false;
    }

    function onWheel(e: WheelEvent) {
        if (!viewport) return;
        e.preventDefault();
        let dy = e.deltaY;
        if (e.deltaMode === 1) dy *= 16; // lines
        else if (e.deltaMode === 2) dy *= minimap.viewH; // pages
        dy = Math.max(-500, Math.min(500, dy));
        const { sx, sy } = local(e);
        minimap.zoomAt(sx, sy, Math.exp(-dy * WHEEL_ZOOM_SPEED));
        updateHover(sx, sy);
    }

    // Wheel needs a non-passive listener to stop the page from scrolling.
    $effect(() => {
        const el = viewport;
        if (!el) return;
        el.addEventListener("wheel", onWheel, { passive: false });
        return () => el.removeEventListener("wheel", onWheel);
    });

    $effect(() => () => {
        cancelRender();
        otmmToken++;
    });

    let viewTransform = $derived(`translate(${minimap.panX}px, ${minimap.panY}px) scale(${minimap.zoom})`);
    let cursor = $derived.by(() => {
        if (panning) return "grabbing";
        if (draggingMarker) return "move";
        if (spaceDown) return "grab";
        const mode = minimap.mode;
        if (mode === "markers") return hoverMarkerId === null ? "crosshair" : "move";
        if (mode === "paint") {
            const stage = minimap.importDraft?.stage;
            if (stage === "dest") return "move";
            return stage === "source" || (minimap.canPaint && minimap.paintTool !== "import") ? "crosshair" : "grab";
        }
        if (mode === "areas") {
            if (hoverNpcId !== null || hoverLabelId !== null) return "move";
            return minimap.addingNpc ? "copy" : "grab";
        }
        return hoverMarkerId === null ? "grab" : "pointer";
    });
    let hoverText = $derived.by(() => {
        const h = minimap.hover;
        if (!h) return "";
        const pos = translate("minimap.hover.position", { x: h.x, y: h.y, z: h.z });
        return h.area ? `${pos} · ${h.area}` : pos;
    });
</script>

<svelte:window onkeydown={onKeyDown} onkeyup={onKeyUp} onblur={() => (spaceDown = false)} />

<div
    class="mm-map-view"
    style:background={LAYER_BACKGROUND[layer]}
    style:cursor
    role="application"
    aria-label={translate("minimap.view.hint")}
    bind:this={viewport}
    bind:clientWidth={minimap.viewW}
    bind:clientHeight={minimap.viewH}
    onpointerdown={onPointerDown}
    onpointermove={onPointerMove}
    onpointerup={onPointerUp}
    onpointercancel={cancelPress}
    onlostpointercapture={cancelPress}
    onpointerenter={() => (pointerInside = true)}
    onpointerleave={() => {
        pointerInside = false;
        if (!press) clearHover();
    }}
>
    <div class="mm-world" style:transform={viewTransform}>
        <div class="mm-base" bind:this={host}></div>
        {#each paintChunks as p (p.chunk.canvas)}
            <div
                class="mm-paint-chunk"
                style:left={`${p.chunk.x + p.shift}px`}
                style:top={`${p.chunk.y + p.shift}px`}
                style:width={`${PAINT_CHUNK}px`}
                style:height={`${PAINT_CHUNK}px`}
                style:z-index={p.zIndex}
                use:mountCanvas={p.chunk.canvas}
            ></div>
        {/each}
        {#if layer === "otmm" && otmmImg && otmmExtent}
            <img
                src={otmmImg}
                alt="minimap"
                class="mm-otmm"
                draggable="false"
                style:image-rendering={otmmPixelated ? "pixelated" : "auto"}
                style:left={`${otmmExtent.x}px`}
                style:top={`${otmmExtent.y}px`}
                style:width={`${otmmExtent.w}px`}
                style:height={`${otmmExtent.h}px`}
            />
        {/if}
    </div>
    <MarkerOverlay bind:this={overlay} {masks} {masksVersion} {hoverMarkerId} hoverZoneId={minimap.hoverZoneId} />

    {#if emptyText}
        <p class="mm-empty">{emptyText}</p>
    {/if}
    {#if tooltip}
        <div class="mm-tooltip" style:left={`${Math.max(0, Math.min(tooltip.x + 14, minimap.viewW - 290))}px`} style:top={`${tooltipTop}px`} bind:clientHeight={tooltipH}>
            {tooltip.text}
        </div>
    {/if}
    <div class="mm-statusbar" bind:clientHeight={statusH}>
        <span class="mm-hover">{hoverText}</span>
        {#if progress}<span class="mm-progress">{progress}</span>{/if}
    </div>
</div>

<style>
    .mm-map-view {
        position: relative;
        flex: 1;
        min-width: 0;
        min-height: 0;
        overflow: hidden;
        user-select: none;
        touch-action: none;
    }
    .mm-world {
        position: absolute;
        left: 0;
        top: 0;
        transform-origin: 0 0;
    }
    .mm-base,
    .mm-base :global(canvas),
    .mm-otmm {
        position: absolute;
        left: 0;
        top: 0;
    }
    .mm-base :global(canvas),
    .mm-otmm {
        display: block;
        max-width: none;
        -webkit-user-drag: none;
        pointer-events: none;
    }
    .mm-paint-chunk {
        position: absolute;
        pointer-events: none;
    }
    .mm-paint-chunk :global(canvas) {
        display: block;
        width: 100%;
        height: 100%;
        image-rendering: pixelated;
    }
    .mm-empty {
        position: absolute;
        inset: 40% 1rem auto;
        margin: 0;
        text-align: center;
        color: #ddd;
        text-shadow: 0 1px 2px #000;
        pointer-events: none;
    }
    .mm-tooltip {
        position: absolute;
        max-width: 280px;
        padding: 0.3rem 0.5rem;
        background: rgba(10, 10, 14, 0.92);
        color: #fff;
        border: 1px solid rgba(255, 255, 255, 0.2);
        border-radius: var(--radius-md);
        font-size: 0.8rem;
        white-space: pre-wrap;
        pointer-events: none;
        z-index: 2;
    }
    .mm-statusbar {
        position: absolute;
        left: 0;
        right: 0;
        bottom: 0;
        display: flex;
        gap: 1rem;
        justify-content: space-between;
        padding: 0.25rem 0.6rem;
        background: rgba(0, 0, 0, 0.55);
        color: #eee;
        font-size: 0.78rem;
        font-variant-numeric: tabular-nums;
        pointer-events: none;
        min-height: 1.4rem;
    }
    .mm-hover {
        overflow: hidden;
        text-overflow: ellipsis;
        white-space: nowrap;
    }
    .mm-progress {
        flex-shrink: 0;
        color: #bbb;
    }
</style>
