<script setup lang="ts">
// A rendered chat answer. A component of its own so that typing or a streamed answer
// re-renders only what changed, not the Markdown of the whole history.
import { computed } from 'vue';
import { renderMarkdown } from '../utils/markdown';

const props = defineProps<{ text: string }>();
const html = computed(() => renderMarkdown(props.text));
</script>

<template>
  <!-- eslint-disable-next-line vue/no-v-html -- escaped by renderMarkdown -->
  <div v-html="html" />
</template>
