<script lang="ts">
    import { MARKER_ICON_PX, markerFallbackColor } from "./minimapMath";
    import { minimap } from "../../../stores/minimapState.svelte";

    interface Props {
        type: number;
        /** Side in CSS px (whole multiples of 11 stay crisp). */
        size?: number;
    }
    let { type, size = MARKER_ICON_PX }: Props = $props();

    let ratio = $derived(size / MARKER_ICON_PX);
</script>

{#if minimap.iconsUrl}
    <span
        class="mk-icon"
        style:width={`${size}px`}
        style:height={`${size}px`}
        style:background-image={`url(${minimap.iconsUrl})`}
        style:background-size={`auto ${size}px`}
        style:background-position={`${-type * MARKER_ICON_PX * ratio}px 0`}
    ></span>
{:else}
    <span
        class="mk-icon mk-dot"
        style:width={`${size}px`}
        style:height={`${size}px`}
        style:background-color={markerFallbackColor(type)}
    ></span>
{/if}

<style>
    .mk-icon {
        display: inline-block;
        flex-shrink: 0;
        background-repeat: no-repeat;
        image-rendering: pixelated;
        vertical-align: middle;
    }
    .mk-dot {
        border-radius: 50%;
        border: 1px solid rgba(0, 0, 0, 0.6);
        box-sizing: border-box;
    }
</style>
