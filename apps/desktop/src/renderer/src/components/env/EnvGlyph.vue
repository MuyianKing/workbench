<script setup lang="ts">
import type { EnvRuntimeId, EnvServiceId } from '@workbench/environment'

/**
 * 环境页 / 首页「本地服务」的身份图标：五个手画的单色线稿。
 *
 * 不用 Element Plus 图标，是因为它没有 Node / Java / Python / MySQL / Redis 这几个品牌字形；
 * 也不用彩色 logo —— 颜色归卡片的身份色（见 global.css 的 --env-accent），图标只取 currentColor，
 * 换主题 / 换身份色时它自己跟着走。
 */
defineProps<{ kind: EnvRuntimeId | EnvServiceId }>()
</script>

<template>
  <svg
    v-if="kind === 'node'"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="M8 1.9l5.3 3.05v6.1L8 14.1l-5.3-3.05v-6.1z" />
    <text x="8" y="10.7" text-anchor="middle" font-family="monospace" font-size="5.4" font-weight="700" fill="currentColor" stroke="none">JS</text>
  </svg>

  <svg
    v-else-if="kind === 'java'"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="M4.1 6.1h7v4.1a2.9 2.9 0 0 1-2.9 2.9H7A2.9 2.9 0 0 1 4.1 10.2z" />
    <path d="M11.1 7.1h1.1a1.8 1.8 0 0 1 0 3.6h-1.1" />
    <path d="M6.1 4.6c0-1 .8-1 .8-2.1M9 4.6c0-1 .8-1 .8-2.1" />
  </svg>

  <svg
    v-else-if="kind === 'python'"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="M8 2.5A3.5 3.5 0 0 0 4.5 6v1h3.2a1.8 1.8 0 0 1 1.8 1.8V10" />
    <path d="M8 13.5A3.5 3.5 0 0 0 11.5 10V9H8.3A1.8 1.8 0 0 1 6.5 7.2V6" />
    <circle cx="6.5" cy="4.7" r=".55" fill="currentColor" stroke="none" />
    <circle cx="9.5" cy="11.3" r=".55" fill="currentColor" stroke="none" />
  </svg>

  <svg
    v-else-if="kind === 'mysql'"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <ellipse cx="8" cy="3.6" rx="4.5" ry="1.7" />
    <path d="M3.5 3.6v8.8c0 1 2 1.7 4.5 1.7s4.5-.7 4.5-1.7V3.6" />
    <path d="M3.5 8c0 1 2 1.7 4.5 1.7s4.5-.7 4.5-1.7" />
  </svg>

  <svg
    v-else
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
  >
    <path d="M8.9 2.3L4.4 8.8h2.9L7 13.7l4.6-6.5H8.5z" />
  </svg>
</template>

<style scoped>
svg {
  width: 100%;
  height: 100%;
  stroke-width: 1.35;
}
</style>
