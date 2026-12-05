<script setup lang="ts">
import { computed } from "vue";
import {
  KIND_ICONS,
  KIND_LABELS,
  getFileExtension,
  type SearchResult,
} from "../types";

const props = defineProps<{
  item: SearchResult;
  index: number;
  selected: boolean;
}>();

const emit = defineEmits<{
  hover: [index: number];
  leave: [];
  activate: [index: number];
}>();

const fileExt = computed(() => getFileExtension(props.item));
</script>

<template>
  <button
    :id="`result-${index}`"
    class="row"
    :class="{ selected }"
    type="button"
    role="option"
    tabindex="-1"
    :aria-selected="selected"
    @mouseenter="emit('hover', index)"
    @mouseleave="emit('leave')"
    @click="emit('activate', index)"
  >
    <img v-if="item.icon" class="app-icon" :src="item.icon" alt="" />
    <span
      v-else-if="fileExt"
      class="file-type-icon"
      :class="{ 'is-long': fileExt.length > 3 }"
      aria-hidden="true"
    >
      {{ fileExt }}
    </span>
    <svg v-else class="ti stroke-icon" aria-hidden="true">
      <use :href="`#i-${KIND_ICONS[item.kind]}`" />
    </svg>
    <span class="row-main">
      <span class="title">{{ item.title }}</span>
      <span v-if="item.subtitle" class="subtitle">{{ item.subtitle }}</span>
    </span>
    <span class="meta">
      <span class="type">{{ KIND_LABELS[item.kind] }}</span>
      <span class="hint">{{ item.hint }}</span>
    </span>
  </button>
</template>
