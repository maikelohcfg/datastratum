<script setup lang="ts">
import { computed, ref } from "vue";
import { useData, withBase } from "vitepress";

const props = defineProps<{ name: string; alt: string; width: number; height: number; hero?: boolean }>();
const { isDark } = useData();
const url = computed(() => withBase("/images/" + props.name + (isDark.value ? "-dark.png" : "-light.png")));
const viewer = ref<HTMLDialogElement>();
const full = ref(false);
</script>

<template>
  <div class="guide-shot">
    <button class="shot-thumbnail" type="button" :aria-label="'Enlarge screenshot. ' + alt" aria-haspopup="dialog"
      @click="full = false; viewer?.showModal()">
      <img :src="url" :alt="alt" :width="width" :height="height" :loading="hero ? 'eager' : 'lazy'" decoding="async">
      <span aria-hidden="true">
        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round">
          <circle cx="10" cy="10" r="7"/><path d="m15 15 6 6M7 10h6M10 7v6"/>
        </svg>
        Enlarge screenshot
      </span>
    </button>
    <dialog ref="viewer" aria-label="Enlarged screenshot" @click.self="viewer?.close()">
      <div class="shot-toolbar">
        <button type="button" :aria-pressed="full" @click="full = !full">{{ full ? "Fit to window" : "Actual size" }}</button>
        <button type="button" autofocus @click="viewer?.close()">Close</button>
      </div>
      <div class="shot-scroll" tabindex="0" role="region" aria-label="Screenshot" :class="{ full }">
        <img :src="url" :alt="alt" loading="lazy">
      </div>
    </dialog>
  </div>
</template>
