<script lang="ts">
    // "?" help button of the map screen's complex options: its tooltip shows
    // on hover / keyboard focus (Escape or leaving hides it) and is linked by
    // aria-describedby, so screen readers read it too. A control it explains
    // can point at the same text with `aria-describedby={id}`. The bubble is
    // fixed-positioned (escapes the scrolling panels) and kept in the viewport.
    import { tick } from "svelte";
    import { translate } from "../../../i18n";

    interface Props {
        /** Tooltip text (plain text). */
        text: string;
        /** What it explains: the button's accessible name is "About: <topic>". */
        topic: string;
        /** Id of the tooltip element (a unique one by default). */
        id?: string;
    }

    const uid = $props.id();
    let { text, topic, id = `mm-tip-${uid}` }: Props = $props();

    /** Gap between the button and the bubble / the bubble and the window edge (px). */
    const GAP = 6;
    const EDGE = 8;

    let open = $state(false);
    let button = $state<HTMLButtonElement | null>(null);
    let bubble = $state<HTMLSpanElement | null>(null);
    let left = $state(0);
    let top = $state(0);

    /** Below the button (above when it would leave the window), horizontally centred and clamped. */
    function place() {
        if (!button || !bubble) return;
        const r = button.getBoundingClientRect();
        const b = bubble.getBoundingClientRect();
        const vw = globalThis.innerWidth;
        const vh = globalThis.innerHeight;
        left = Math.max(EDGE, Math.min(r.left + r.width / 2 - b.width / 2, vw - b.width - EDGE));
        const below = r.bottom + GAP;
        top = below + b.height > vh - EDGE ? Math.max(EDGE, r.top - GAP - b.height) : below;
    }

    async function show() {
        open = true;
        await tick();
        place();
    }

    function hide() {
        open = false;
    }

    function onKeyDown(e: KeyboardEvent) {
        if (e.key === "Escape" && open) {
            e.stopPropagation();
            hide();
        }
    }

    // A scroll moves the button away from the fixed bubble: hide it.
    $effect(() => {
        if (!open) return;
        globalThis.addEventListener("scroll", hide, true);
        return () => globalThis.removeEventListener("scroll", hide, true);
    });
</script>

<button
    type="button"
    class="mm-tip"
    aria-label={translate("minimap.tip.about", { topic })}
    aria-describedby={id}
    bind:this={button}
    onpointerenter={show}
    onpointerleave={hide}
    onfocus={show}
    onblur={hide}
    onclick={show}
    onkeydown={onKeyDown}>?</button
>
<span class="mm-tip-bubble" class:open role="tooltip" {id} bind:this={bubble} style:left={`${left}px`} style:top={`${top}px`}>{text}</span>

<style>
    .mm-tip {
        flex-shrink: 0;
        width: 1.05rem;
        height: 1.05rem;
        padding: 0;
        border: 1px solid var(--border-color);
        border-radius: 50%;
        background: transparent;
        color: var(--text-muted);
        font-size: 0.68rem;
        font-weight: 700;
        line-height: 1;
        text-transform: none;
        letter-spacing: 0;
        cursor: help;
    }
    .mm-tip:hover,
    .mm-tip:focus-visible {
        color: var(--text-primary);
        border-color: var(--primary-accent);
    }
    .mm-tip-bubble {
        position: fixed;
        z-index: 1000;
        display: none;
        width: max-content;
        max-width: 300px;
        padding: 0.45rem 0.6rem;
        background: var(--tertiary-bg);
        color: var(--text-primary);
        border: 1px solid var(--border-hover);
        border-radius: var(--radius-md);
        box-shadow: var(--shadow-lg);
        font-size: 0.78rem;
        font-weight: 400;
        line-height: 1.4;
        text-transform: none;
        letter-spacing: normal;
        white-space: normal;
        pointer-events: none;
    }
    .mm-tip-bubble.open {
        display: block;
    }
</style>
