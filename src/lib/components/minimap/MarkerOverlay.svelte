<script lang="ts">
    // One screen-space canvas over the map: zones, NPCs, markers, labels and
    // the map-edit guides (grid, brush cursor, rectangle, imports), redrawn
    // when the view, floor, data or toggles change. Hit-testing uses grid
    // buckets (thousands of markers, no DOM nodes) and the drawn label boxes.
    import {
        BucketIndex,
        buildLabels,
        fieldCenterOnScreen,
        floorShift,
        markerAlpha,
        markerFallbackColor,
        markerIconDevicePx,
        screenToWorld,
        surfaceShift,
        type WorldRect,
    } from "./minimapMath";
    import type { ZoneMaskCache } from "./zoneMasks";
    import { destFits, gridRect, isVoid, rectFromCorners, rgbOf, rgbToHex } from "./mapEdits";
    import { minimap, type EditableMarker, type EditableNpc } from "../../../stores/minimapState.svelte";

    interface Props {
        masks: ZoneMaskCache | null;
        /** Bumped when a mask finishes decoding (redraw trigger). */
        masksVersion: number;
        hoverMarkerId: number | null;
        hoverZoneId: number | null;
    }
    let { masks, masksVersion, hoverMarkerId, hoverZoneId }: Props = $props();

    /** Subarea captions only once the map is zoomed in this far (px per field). */
    const SUBAREA_LABEL_ZOOM = 1;
    const NPC_RADIUS = 3; // CSS px
    const PICKED_LABEL_RADIUS = 18; // CSS px, ring around a picked area that has no mask
    const HIT_SLOP = 2; // CSS px around an icon
    const ZONE_ALPHA = 0.3;
    const ZONE_HOVER_ALPHA = 0.55;

    let canvas = $state<HTMLCanvasElement | null>(null);

    const typeVisible = (t: number) => minimap.markerTypes[t] ?? true;

    // Markers drawn on the current floor: own floor (opaque, hit-testable)
    // and other above-ground floors (0.4, shifted like the client).
    let ownMarkers = $derived(
        minimap.overlays.markers
            ? minimap.markers.filter((m) => m.z === minimap.floor && typeVisible(m.type))
            : [],
    );
    let otherMarkers = $derived(
        minimap.overlays.markers
            ? minimap.markers.filter(
                  (m) => m.z !== minimap.floor && markerAlpha(m.z, minimap.floor) > 0 && typeVisible(m.type),
              )
            : [],
    );
    let markerIndex = $derived(new BucketIndex(ownMarkers, (m) => m));
    let floorNpcs = $derived(
        minimap.overlays.npcs ? minimap.npcs.filter((n) => n.z === minimap.floor) : [],
    );
    let npcIndex = $derived(new BucketIndex(floorNpcs, (n) => n));
    let labels = $derived(minimap.mapdat ? buildLabels(minimap.areas, minimap.mapdat.subareas) : []);
    /** Screen boxes (CSS px) of the labels drawn last frame, in draw order (hit-testing). */
    let labelBoxes: { id: number; x0: number; y0: number; x1: number; y1: number }[] = [];

    const dpr = () => globalThis.devicePixelRatio || 1;

    /** Own-floor marker under a viewport point, if any. */
    export function hitMarker(sx: number, sy: number): EditableMarker | null {
        const z = minimap.zoom;
        const r = (markerIconDevicePx(z, dpr()) / dpr() / 2 + HIT_SLOP) / z;
        const w = screenToWorld(minimap.view, sx, sy);
        return markerIndex.nearest(w.x, w.y, r);
    }

    /** NPC (current floor) under a viewport point, if any. */
    export function hitNpc(sx: number, sy: number): EditableNpc | null {
        const z = minimap.zoom;
        const w = screenToWorld(minimap.view, sx, sy);
        return npcIndex.nearest(w.x, w.y, (NPC_RADIUS + HIT_SLOP) / z);
    }

    /** Area whose caption (as drawn last frame) is under a viewport point, topmost first. */
    export function hitLabel(sx: number, sy: number): number | null {
        for (let i = labelBoxes.length - 1; i >= 0; i--) {
            const b = labelBoxes[i];
            if (sx >= b.x0 && sx <= b.x1 && sy >= b.y0 && sy <= b.y1) return b.id;
        }
        return null;
    }

    /** World rect visible on screen, grown by `margin` CSS px. */
    function visibleWorld(margin: number): WorldRect {
        const v = minimap.view;
        const p0 = screenToWorld(v, -margin, -margin);
        const p1 = screenToWorld(v, minimap.viewW + margin, minimap.viewH + margin);
        return { x: p0.x, y: p0.y, w: p1.x - p0.x, h: p1.y - p0.y };
    }

    function inRect(r: WorldRect, x: number, y: number): boolean {
        return x >= r.x && y >= r.y && x <= r.x + r.w && y <= r.y + r.h;
    }

    /** Subarea masks: all (Areas fill overlay), the hovered one and the picked area (highlighted, its extent outlined). */
    function drawZones(ctx: CanvasRenderingContext2D, shift: number, ratio: number) {
        const md = minimap.mapdat;
        if (!md || !masks) return;
        const v = minimap.view;
        const vis = visibleWorld(0);
        const picked = minimap.selectedZone;
        const pickedIds = new Set(picked?.ids ?? []);
        for (const s of md.subareas) {
            const showAll = minimap.overlays.zones;
            const lit = s.area_id === hoverZoneId || pickedIds.has(s.area_id);
            if (!showAll && !lit) continue;
            const m = masks.get(s.area_id);
            if (!m) continue;
            const x = s.x + shift;
            const y = s.y + shift;
            if (x > vis.x + vis.w || y > vis.y + vis.h || x + m.w < vis.x || y + m.h < vis.y) continue;
            ctx.globalAlpha = lit ? ZONE_HOVER_ALPHA : ZONE_ALPHA;
            ctx.drawImage(m.tinted, (x * v.zoom + v.panX) * ratio, (y * v.zoom + v.panY) * ratio, m.w * v.zoom * ratio, m.h * v.zoom * ratio);
        }
        ctx.globalAlpha = 1;
        const ext = picked?.extent;
        if (ext) {
            outline(ctx, { x: ext.x + shift, y: ext.y + shift, w: ext.w, h: ext.h }, ratio, "#ffd015", true);
        } else if (picked) {
            // No subarea mask: mark the area's label position instead (even with names off).
            const l = labels.find((label) => label.id === picked.id);
            if (l) {
                const c = fieldCenterOnScreen(v, l.x, l.y, shift);
                ctx.strokeStyle = "#ffd015";
                ctx.lineWidth = 2 * ratio;
                ctx.setLineDash([6 * ratio, 4 * ratio]);
                ctx.beginPath();
                ctx.arc(c.x * ratio, c.y * ratio, PICKED_LABEL_RADIUS * ratio, 0, Math.PI * 2);
                ctx.stroke();
                ctx.setLineDash([]);
            }
        }
    }

    function drawNpcs(ctx: CanvasRenderingContext2D, ratio: number) {
        const vis = visibleWorld(NPC_RADIUS * 2);
        ctx.fillStyle = "#ffd015";
        ctx.strokeStyle = "rgba(0,0,0,0.8)";
        ctx.lineWidth = ratio;
        let selected: EditableNpc | null = null;
        for (const n of floorNpcs) {
            if (n.id === minimap.selectedNpcId) selected = n;
            if (!inRect(vis, n.x, n.y)) continue;
            const c = fieldCenterOnScreen(minimap.view, n.x, n.y, 0);
            ctx.beginPath();
            ctx.arc(c.x * ratio, c.y * ratio, NPC_RADIUS * ratio, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();
        }
        if (selected) {
            const c = fieldCenterOnScreen(minimap.view, selected.x, selected.y, 0);
            ctx.strokeStyle = "#ffffff";
            ctx.lineWidth = 2 * ratio;
            ctx.beginPath();
            ctx.arc(c.x * ratio, c.y * ratio, (NPC_RADIUS + 3) * ratio, 0, Math.PI * 2);
            ctx.stroke();
        }
    }

    function drawMarker(ctx: CanvasRenderingContext2D, m: EditableMarker, shift: number, size: number, ratio: number) {
        const c = fieldCenterOnScreen(minimap.view, m.x, m.y, shift);
        const left = Math.round(c.x * ratio) - Math.floor(size / 2);
        const top = Math.round(c.y * ratio) - Math.floor(size / 2);
        const img = minimap.iconsImg;
        const cells = img ? Math.floor(img.width / Math.max(1, img.height)) : 0;
        if (img && m.type < cells) {
            const cell = img.height;
            ctx.drawImage(img, m.type * cell, 0, cell, cell, left, top, size, size);
        } else {
            ctx.fillStyle = markerFallbackColor(m.type);
            ctx.beginPath();
            ctx.arc(left + size / 2, top + size / 2, size / 3, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();
        }
    }

    function drawMarkers(ctx: CanvasRenderingContext2D, ratio: number) {
        const size = markerIconDevicePx(minimap.zoom, ratio);
        const vis = visibleWorld(size);
        ctx.imageSmoothingEnabled = false;
        ctx.strokeStyle = "rgba(0,0,0,0.8)";
        ctx.lineWidth = ratio;
        ctx.globalAlpha = 0.4;
        for (const m of otherMarkers) {
            const shift = floorShift(m.z, minimap.floor);
            if (!inRect(vis, m.x + shift, m.y + shift)) continue;
            ctx.globalAlpha = markerAlpha(m.z, minimap.floor);
            drawMarker(ctx, m, shift, size, ratio);
        }
        ctx.globalAlpha = 1;
        let selected: EditableMarker | null = null;
        let hovered: EditableMarker | null = null;
        for (const m of ownMarkers) {
            if (m.id === minimap.selectedId) selected = m;
            if (m.id === hoverMarkerId) hovered = m;
            if (inRect(vis, m.x, m.y)) drawMarker(ctx, m, 0, size, ratio);
        }
        const ring = (m: EditableMarker, color: string) => {
            const c = fieldCenterOnScreen(minimap.view, m.x, m.y, 0);
            const pad = 2 * ratio;
            ctx.strokeStyle = color;
            ctx.lineWidth = 2 * ratio;
            ctx.strokeRect(
                Math.round(c.x * ratio) - size / 2 - pad,
                Math.round(c.y * ratio) - size / 2 - pad,
                size + pad * 2,
                size + pad * 2,
            );
        };
        if (hovered && hovered !== selected) ring(hovered, "rgba(255,255,255,0.8)");
        if (selected) ring(selected, "#ffd015");
    }

    function drawLabels(ctx: CanvasRenderingContext2D, shift: number, ratio: number) {
        const vis = visibleWorld(200);
        const showSub = minimap.zoom >= SUBAREA_LABEL_ZOOM;
        // A selected subarea caption is shown at any zoom (it is being edited).
        const selectedId = minimap.mode === "areas" ? minimap.selectedAreaId : null;
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
        ctx.lineJoin = "round";
        ctx.strokeStyle = "rgba(0,0,0,0.85)";
        let selectedBox: (typeof labelBoxes)[number] | null = null;
        // Subareas first so area captions end up on top.
        for (const kind of ["subarea", "area"] as const) {
            const cssPx = kind === "area" ? 14 : 11;
            ctx.font = `${kind === "area" ? 700 : 500} ${cssPx * ratio}px sans-serif`;
            ctx.lineWidth = 3 * ratio;
            ctx.fillStyle = kind === "area" ? "#ffffff" : "#e0e0e0";
            for (const l of labels) {
                if (l.kind !== kind || (kind === "subarea" && !showSub && l.id !== selectedId) || !inRect(vis, l.x + shift, l.y + shift)) continue;
                const c = fieldCenterOnScreen(minimap.view, l.x, l.y, shift);
                ctx.strokeText(l.name, c.x * ratio, c.y * ratio);
                ctx.fillText(l.name, c.x * ratio, c.y * ratio);
                const half = ctx.measureText(l.name).width / ratio / 2 + 2;
                const box = { id: l.id, x0: c.x - half, y0: c.y - cssPx / 2 - 2, x1: c.x + half, y1: c.y + cssPx / 2 + 2 };
                labelBoxes.push(box);
                if (l.id === selectedId) selectedBox = box;
            }
        }
        if (selectedBox) {
            ctx.strokeStyle = "#ffd015";
            ctx.lineWidth = 2 * ratio;
            ctx.strokeRect(selectedBox.x0 * ratio, selectedBox.y0 * ratio, (selectedBox.x1 - selectedBox.x0) * ratio, (selectedBox.y1 - selectedBox.y0) * ratio);
        }
    }

    /** World rectangle → device-px rectangle on the overlay. */
    function screenRect(r: WorldRect, ratio: number): [number, number, number, number] {
        const v = minimap.view;
        return [(r.x * v.zoom + v.panX) * ratio, (r.y * v.zoom + v.panY) * ratio, r.w * v.zoom * ratio, r.h * v.zoom * ratio];
    }

    function outline(ctx: CanvasRenderingContext2D, r: WorldRect, ratio: number, color: string, dashed: boolean) {
        ctx.strokeStyle = color;
        ctx.lineWidth = 2 * ratio;
        ctx.setLineDash(dashed ? [6 * ratio, 4 * ratio] : []);
        ctx.strokeRect(...screenRect(r, ratio));
        ctx.setLineDash([]);
    }

    /** The grid edits / a replace cover (Paint and Replace modes, floors 0-7). */
    function drawGrid(ctx: CanvasRenderingContext2D, ratio: number) {
        const g = minimap.grid;
        if (g) outline(ctx, gridRect(g), ratio, "rgba(255,255,255,0.55)", true);
    }

    /** Paint mode: brush cursor, rectangle being dragged and the import being placed. */
    function drawPaint(ctx: CanvasRenderingContext2D, ratio: number) {
        const z = minimap.floor;
        const draft = minimap.importDraft;
        if (draft?.stage === "source" && draft.src) {
            outline(ctx, draft.src, ratio, "#ffd015", false);
        } else if (draft?.stage === "dest" && draft.src && draft.dest && draft.dest.z === z) {
            const r = { x: draft.dest.x, y: draft.dest.y, w: draft.src.w, h: draft.src.h };
            const g = minimap.grid;
            const ok = !!g && destFits(g, draft.dest, r.w, r.h);
            if (draft.preview) {
                // Darkened under the preview: its void (transparent) squares erase what is there.
                ctx.fillStyle = "rgba(0,0,0,0.45)";
                ctx.fillRect(...screenRect(r, ratio));
                ctx.globalAlpha = 0.9;
                ctx.drawImage(draft.preview, ...screenRect(r, ratio));
                ctx.globalAlpha = 1;
            }
            outline(ctx, r, ratio, ok ? "#2ecc71" : "#e74c3c", false);
        }
        const rect = minimap.rectDraft;
        if (rect && rect.z === z) {
            const r = rectFromCorners(rect.a, rect.b);
            const argb = minimap.paintColor;
            ctx.fillStyle = isVoid(argb) ? "rgba(0,0,0,0.35)" : rgbToHex(rgbOf(argb));
            ctx.globalAlpha = 0.6;
            ctx.fillRect(...screenRect(r, ratio));
            ctx.globalAlpha = 1;
            outline(ctx, r, ratio, "#ffffff", false);
        }
        const h = minimap.hover;
        const tool = minimap.paintTool;
        if (h && !rect && minimap.canPaint && (tool === "brush" || tool === "eraser" || tool === "picker")) {
            const size = tool === "picker" ? 1 : minimap.brushSize;
            const half = Math.floor(size / 2);
            outline(ctx, { x: h.x - half, y: h.y - half, w: size, h: size }, ratio, tool === "eraser" ? "#e74c3c" : "#ffffff", false);
        }
    }

    function draw(el: HTMLCanvasElement) {
        const ratio = dpr();
        const w = Math.max(1, Math.round(minimap.viewW * ratio));
        const h = Math.max(1, Math.round(minimap.viewH * ratio));
        if (el.width !== w) el.width = w;
        if (el.height !== h) el.height = h;
        const ctx = el.getContext("2d");
        if (!ctx) return;
        ctx.setTransform(1, 0, 0, 1, 0, 0);
        ctx.clearRect(0, 0, w, h);
        ctx.imageSmoothingEnabled = false;

        // Labels and zones are floor-7 data: shown on floors 0-7, shifted (7 - z).
        const shift = surfaceShift(minimap.floor);
        labelBoxes = [];
        if (shift !== null) drawZones(ctx, shift, ratio);
        if (floorNpcs.length > 0) drawNpcs(ctx, ratio);
        if (minimap.overlays.markers) drawMarkers(ctx, ratio);
        if (shift !== null && minimap.overlays.labels) drawLabels(ctx, shift, ratio);
        const mode = minimap.mode;
        if (shift !== null && (mode === "paint" || mode === "replace")) drawGrid(ctx, ratio);
        if (mode === "paint") drawPaint(ctx, ratio);
    }

    // Track everything the drawing reads, then draw once per animation frame
    // (wheel bursts and mask arrivals coalesce into a single redraw).
    $effect(() => {
        const el = canvas;
        if (!el) return;
        void [masks, masksVersion]; // redraw when a zone mask arrives
        void [hoverMarkerId, hoverZoneId, minimap.viewW, minimap.viewH, minimap.zoom, minimap.panX, minimap.panY];
        void [minimap.floor, minimap.overlays.zones, minimap.overlays.labels, minimap.overlays.markers];
        void [minimap.selectedId, minimap.iconsImg, minimap.mapdat, ownMarkers, otherMarkers, floorNpcs, labels, minimap.selectedZone];
        // The brush cursor follows the hovered field in Paint mode only.
        void [minimap.mode, minimap.base, minimap.selectedAreaId, minimap.selectedNpcId, minimap.mode === "paint" ? minimap.hover : null];
        void [minimap.paintTool, minimap.brushSize, minimap.paintColor];
        void [minimap.rectDraft, minimap.importDraft, minimap.history];
        const frame = requestAnimationFrame(() => draw(el));
        return () => cancelAnimationFrame(frame);
    });
</script>

<canvas bind:this={canvas} class="mm-overlay" style:width={`${minimap.viewW}px`} style:height={`${minimap.viewH}px`}></canvas>

<style>
    .mm-overlay {
        position: absolute;
        left: 0;
        top: 0;
        pointer-events: none;
    }
</style>
