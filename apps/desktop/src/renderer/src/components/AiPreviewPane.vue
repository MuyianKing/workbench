<script setup lang="ts">
import type { AiPreviewState } from '@workbench/ai'
/**
 * AI 对话右侧的**预览栏**：回答里的文件链接（`[测试](../test.md)`）与轮尾「产物」行
 * 点开就摊在这里。
 *
 * 它是**页内的一个分栏面板，不是弹层**（AppDialog 那套规矩不适用）—— 读文件与继续看对话
 * 要同时进行，弹层只会把对话挡住。取数与授权都在 AiView（路径解析见 resolveAiPreview，
 * 图片的 asset 授权与背景图同一条边界），这里只管三件事：
 *
 *  - **Tab 头**：一个文件一个 Tab，点着切换；行上的 × 关掉那一个（最后一个关掉整栏就没
 *    了，对话占满整行）。Tab 多了横向滚。
 *  - **正文区**：每个文件一个自滚动的页面（`v-show` 保活）—— 切 Tab 不重解析，PPTX 那种
 *    重活在打开那一次干完；每页自己记加载中 / 错因 / 内容。
 *  - **左缘那条缝**：拖着改宽度（宽度住在 AiView，emit 过去钳位后回传）。
 *
 * 宽度定在卡片自己身上（`:style`），比写在列模板里直 —— 反正拖动时每帧都要改它。
 */
import { Close } from '@element-plus/icons-vue'
import { ref } from 'vue'
import AiPreviewDoc from '@/components/AiPreviewDoc.vue'
import AiPreviewHtml from '@/components/AiPreviewHtml.vue'
import AiPreviewSlides from '@/components/AiPreviewSlides.vue'
import MarkdownView from '@/components/MarkdownView.vue'
import XlsxPreview from '@/components/XlsxPreview.vue'
import { startPointerDrag } from '@/composables/use-pointer-drag'

const props = defineProps<{
  previews: AiPreviewState[]
  /** 当前显示的那张 Tab（previews 里某个的 key） */
  activeKey: string
  /** 预览栏宽度（px，AiView 里钳位） */
  width: number
}>()

const emit = defineEmits<{
  activate: [key: string]
  close: [key: string]
  resize: [width: number]
}>()

/**
 * 左缘那条缝：以按下那一刻的宽度为基准，往左拖 = 变宽（与 PanelResizer 同一套做法 ——
 * 不能每帧拿 props.width 现算，钳位会让手感发飘）；拖动期间的光标与文本选择由
 * global.css 的 body.is-resizing-ai-preview 兜住。
 *
 * 这条是特例（拖右栏、方向相反、不落盘），但表现形式跟公共 PanelResizer 一致 ——
 * 拖动期间把手一直亮着，指针滑出缝线也不灭，看着才像拖动没断。
 */
const dragging = ref(false)

function onResizeDown(event: PointerEvent): void {
  if (event.button !== 0)
    return
  event.preventDefault()

  const startWidth = props.width
  dragging.value = true
  startPointerDrag({
    start: { x: event.clientX, y: event.clientY },
    bodyClass: 'is-resizing-ai-preview',
    onMove: (moveEvent, start) => emit('resize', startWidth + (start.x - moveEvent.clientX)),
    onCleanup: () => {
      dragging.value = false
    },
  })
}
</script>

<template>
  <aside class="pane panel" :style="{ width: `${width}px` }">
    <span
      class="pane__resizer"
      :class="{ 'is-dragging': dragging }"
      title="拖动调整预览栏宽度"
      @pointerdown="onResizeDown"
    />

    <header class="pane__tabs">
      <div class="pane__tablist" role="tablist">
        <button
          v-for="state in previews"
          :key="state.key"
          type="button"
          role="tab"
          class="pane__tab"
          :class="{ 'is-active': state.key === activeKey }"
          :aria-selected="state.key === activeKey"
          :title="state.name"
          @click="emit('activate', state.key)"
        >
          <span class="pane__tab-name truncate">{{ state.name }}</span>
          <span
            class="pane__tab-close"
            aria-label="关闭这个预览"
            @click.stop="emit('close', state.key)"
          >
            <el-icon><Close /></el-icon>
          </span>
        </button>
      </div>
    </header>

    <div class="pane__body">
      <section
        v-for="state in previews"
        v-show="state.key === activeKey"
        :key="state.key"
        class="pane__page"
        :class="`is-${state.kind}`"
      >
        <p v-if="state.error" class="pane__note is-fail">
          {{ state.error }}
        </p>
        <p v-else-if="state.loading" class="pane__note">
          正在打开…
        </p>
        <template v-else>
          <MarkdownView
            v-if="state.kind === 'markdown'"
            :source="state.text"
            :resolve-image-src="(src: string) => state.imageSrcs[src] ?? null"
          />
          <AiPreviewDoc v-else-if="state.kind === 'docx'" :binary="state.binary" />
          <AiPreviewSlides v-else-if="state.kind === 'pptx'" :binary="state.binary" />
          <XlsxPreview v-else-if="state.kind === 'sheet'" :binary="state.binary" />
          <AiPreviewHtml
            v-else-if="state.kind === 'html'"
            :source="state.text"
            :image-srcs="state.imageSrcs"
          />
          <img
            v-else-if="state.kind === 'image' && state.imageUrl"
            class="pane__img"
            :src="state.imageUrl"
            :alt="state.name"
          >
          <pre v-else class="pane__text">{{ state.text }}</pre>
        </template>
      </section>
    </div>
  </aside>
</template>

<style scoped>
.pane {
  position: relative; /* 左缘那条拖拽缝以它定位 */
  display: flex;
  flex-direction: column;
  gap: 0; /* 公共 .panel 的 12px gap 会让 Tab 头与正文之间多出一道缝，四边留白就不齐 */
  min-height: 0;
  min-width: 0;
  padding: var(--sp-3);
  /* 公共 .panel 的 overflow:hidden 会把探出左缘半个身位的把手裁成残疾（只剩半截、没有圆角）——
     这条缝和别的面板把手一样要完整显示，所以这里覆盖成 visible。裁切改由内部各自兜：
     Tab 头 .pane__tabs 自己 overflow:hidden 接住圆角，正文 .pane__page 各自滚。 */
  overflow: visible;
}

/**
 * 左缘的拖拽缝：通高 10px 热区，看得见的只有正中间那个小竖条 —— 样式与公共
 * PanelResizer 一字不差：平时隐着，指针落到缝线上或正在拖时才填实（拖动中即使指针
 * 滑出缝线也靠 is-dragging 保持填实，不像断）。
 *
 * 落点：缝线是预览栏与对话栏之间的那条 gap（宽度取设置里的 --card-gap，见 AiView 的
 * .ai-view__console）。这条缝相对 .pane 的 padding box 定位：先退回面板的 1px 边框，
 * 再往左半个 gap 到缝线中线，最后退半个把手宽让它的中心压在中线上。
 * 这条的特例只在逻辑上：拖右栏、方向相反、不落盘 —— 表现形式与其他把手一致。
 */
.pane__resizer {
  position: absolute;
  top: 0;
  bottom: 0;
  left: calc(-1px - var(--card-gap, 10px) / 2 - 5px);
  width: 10px;
  cursor: ew-resize;
  z-index: 10;
}

.pane__resizer::after {
  content: '';
  position: absolute;
  top: 50%;
  left: 50%;
  width: 8px;
  height: 34px;
  transform: translate(-50%, -50%);
  border: 1px solid var(--ink);
  border-radius: var(--r-pill);
  background: var(--bg-surface);
  opacity: 0;
  transition: opacity 0.15s ease, background 0.15s ease;
}

.pane__resizer:hover::after,
.pane__resizer.is-dragging::after {
  background: var(--ink);
  opacity: 1;
}

/* Tab 头：一行可横滚的标签；底部一条细线把它与正文分开 */
.pane__tabs {
  flex-shrink: 0;
  border-bottom: 1px solid var(--border);
}

.pane__tablist {
  display: flex;
  gap: 2px;
  overflow-x: auto;
  padding-bottom: 4px;
}

.pane__tab {
  display: inline-flex;
  flex-shrink: 0;
  align-items: center;
  gap: 2px;
  max-width: 160px;
  padding: 2px 4px 2px 8px;
  border: 0;
  border-radius: var(--r-sm);
  background: transparent;
  color: var(--ink-3);
  font: inherit;
  font-size: var(--fs-meta);
  cursor: pointer;
}

.pane__tab:hover {
  color: var(--ink-2);
  background: var(--bg-inset);
}

/* 摊开的那张：字最重、底最实 */
.pane__tab.is-active {
  color: var(--ink);
  background: var(--bg-inset);
}

/* 行内那颗 ×：平时淡着，悬停抬头 */
.pane__tab-close {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  width: 16px;
  height: 16px;
  border-radius: var(--r-sm);
  font-size: 10px;
  opacity: 0.55;
}

.pane__tab-close:hover {
  opacity: 1;
  background: var(--border);
}

/**
 * 正文区：一个文件一层页面，每层自己滚（切 Tab 用 v-show，滚动位置与渲染结果都留在原地，
 * PPTX 不重解析）。html 那层不滚 —— 沙箱 iframe 撑满，滚在它自己里面。
 */
.pane__body {
  position: relative;
  flex: 1;
  min-height: 0;
}

.pane__page {
  position: absolute;
  inset: 0;
  overflow-y: auto;
  /* 滚动条不占布局：global.css 那条 10px 槽只占右侧 / 底部，会让四边空隙不一致
     （右比左宽、下跟上不等）。隐藏滑轨后用滚轮照常滚，四边只剩各自的 padding。 */
  scrollbar-width: none;
}

.pane__page:deep(::-webkit-scrollbar) {
  display: none;
}

.pane__page.is-html {
  overflow: hidden;
}

.pane__note {
  margin: 0;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  line-height: 1.7;
}

.pane__note.is-fail {
  color: var(--st-fail);
}

.pane__text {
  margin: 0;
  color: var(--ink-2);
  font-family: var(--font-mono);
  font-size: var(--fs-meta);
  line-height: 1.7;
  white-space: pre-wrap;
  word-break: break-word;
}

/* 图片按它自己的比例缩到栏宽为止，不放大 */
.pane__img {
  display: block;
  max-width: 100%;
  margin: 0 auto;
}
</style>
