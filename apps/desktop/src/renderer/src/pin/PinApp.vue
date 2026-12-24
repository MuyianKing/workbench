<script setup lang="ts">
/**
 * 钉图窗口：一张图钉在屏幕上（置顶、拖得动、滚轮缩放、Ctrl+滚轮调透明度、右键出菜单）。
 *
 * ## 拖动交给系统，位置由 Rust 记账
 *
 * 整张图标了 `data-tauri-drag-region`：按下拖动是**系统在搬这扇窗口**（不是我们在 JS 里
 * 一帧一帧地 set_position），所以拖起来跟原生窗口一样跟手。位置不用前端回传 ——
 * Rust 在窗口的 `Moved` 事件里把几何写回记账（见 pin.rs 的 sync_geometry）。
 *
 * ## 缩放与透明度
 *
 * 窗口本身就是图片的尺寸，所以「缩放图片」= 改窗口的尺寸与位置，由 `pinState` 落到系统上。
 * 算式在 `@workbench/capture` 的纯函数里（以光标为不动点、保持长宽比、夹上下限），这里只管接事件。
 */
import type { PinRecord, Point } from '@/types'
import { clampPinOpacity, clampPinSize, defaultCaptureName, fitPinSize, splitPath, zoomAround } from '@workbench/capture'
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { assetUrl } from '@/workbench/bridge'
import PinMenu from './PinMenu.vue'

const record = ref<PinRecord | null>(null)
const imageUrl = ref('')
const failure = ref('')
const hovering = ref(false)
const menu = ref<{ x: number, y: number } | null>(null)
/** 当前窗口的 DPI 缩放（跨屏拖动会变，resize 时刷新） */
const dpr = ref(window.devicePixelRatio || 1)
/** 当前这张 PNG 的原始像素尺寸（用来判断是否 1:1 显示） */
const natural = ref<{ width: number, height: number } | null>(null)
/** `pin:sync` 的订阅收尾函数（窗口池复用，新图靠这条事件换画面） */
let stopSync: (() => void) | undefined
/** 系统拖动 / 缩放的几何订阅收尾函数 */
let stopGeometry: (() => void) | undefined

/** 缩放档：一次滚轮走 10% */
const ZOOM_STEP = 1.1
/** 透明度档：一次滚轮走 5 个点 */
const OPACITY_STEP = 5

/** 刷新 DPI 缩放；跨屏拖动 / 改系统缩放后窗口仍按物理像素铺满 */
function refreshDpr(): void {
  dpr.value = window.devicePixelRatio || 1
}

/**
 * 图片样式：按**物理像素 ÷ 当前 DPI 缩放**给精确 CSS 尺寸，不让 `width: 100%` 走视口取整。
 *
 * 125% 屏上 1548 物理像素 ÷ 1.25 = 1238.4 CSS 像素，而 WebView2 的整数 DIP 视口会截成
 * 1238；`width: 100%` 经 1.25 放大只有 1547.5 设备像素，跟窗口差半像素，整张图被重采样，
 * ClearType 的橙/蓝子像素就糊成灰。显式给 1238.4px 才是 1:1 映射到 1548 物理像素。
 * 100% 不透明度时不挂 `opacity`（少一层 CSS 合成表面），只在调透明时挂。
 * 只有窗口尺寸等于图片原始像素时才走最近邻（`pixelated`），缩放后交回浏览器插值。
 */
const exact = computed(() => {
  const current = record.value
  const size = natural.value
  return Boolean(current && size && current.width === size.width && current.height === size.height)
})

const imageStyle = computed(() => {
  const current = record.value
  if (!current)
    return {}
  const scale = dpr.value
  return {
    width: `${current.width / scale}px`,
    height: `${current.height / scale}px`,
    imageRendering: exact.value ? 'pixelated' : 'auto',
    ...(current.opacity < 100
      ? { opacity: current.opacity / 100 }
      : {}),
  }
})

/** 把这一扇窗当前该显示的那张图换上去（窗口池复用：同一页先空后接图是常态） */
function applyRecord(info: PinRecord): void {
  if (record.value?.id === info.id) {
    // `pin:sync` 与起手补问 `pinContext` 可能先后到同一条：不重置图片，也不重复报就绪
    record.value = {
      ...record.value,
      ...info,
    }
    return
  }
  failure.value = ''
  menu.value = null
  hovering.value = false
  refreshDpr()
  natural.value = null
  record.value = info
  // 图片由 Rust 按文件授权给 asset 协议（见 pin.rs），这里拿到的是能直接加载的 URL
  imageUrl.value = assetUrl(info.file)
}

/** 收工 / 池子空闲态：清掉上一张图，等 `pin:sync` 叫下一张（窗口这时已被 Rust 藏起来） */
function clearPin(): void {
  record.value = null
  imageUrl.value = ''
  natural.value = null
  failure.value = ''
  menu.value = null
  hovering.value = false
}

/** 报就绪：IPC 失败要落一声日志，不能 void 掉让 rejection 变成未处理异常 */
function reportReady(): void {
  const current = record.value
  if (!current)
    return
  window.workbench.pinReady(current.id).catch((error) => {
    console.error('[pin] 报就绪失败（Rust 会等 1 秒超时才显示窗口）', error)
  })
}

function onImageLoad(event: Event): void {
  const image = event.currentTarget as HTMLImageElement
  natural.value = { width: image.naturalWidth, height: image.naturalHeight }
  // 图已经解码到页面上了：Rust 等到这一下才显示窗口（遮罩不会先收掉露出一段空窗）
  reportReady()
}

function onImageError(): void {
  failure.value = '这张图读不出来'
  reportReady()
}

onMounted(async () => {
  // 订阅**先**挂上，而且等它真的挂上：窗口池复用后 Rust 推一条 `pin:sync` 就换了画面，
  // 挂上之前被分配到的那张由稍后的 `pinContext` 补问接住（与遮罩同一条口径）。
  stopSync = await window.workbench.onPinSync((next) => {
    if (next)
      applyRecord(next)
    else
      clearPin()
  })
  // 拖动是系统在搬窗口，前端不参与；Rust 每次几何变动会定向推给这一扇窗，刷新记账，
  // 否则滚轮缩放拿旧坐标算不动点会把图挪回拖动前的位置
  stopGeometry = await window.workbench.onPinGeometry((geometry) => {
    if (!record.value)
      return
    record.value = {
      ...record.value,
      ...geometry,
    }
  })
  window.addEventListener('keydown', onKeyDown)
  window.addEventListener('resize', refreshDpr)

  // 再补问一次：订阅生效之前分到的图由这里接住；池子空闲时回 null，安静等下一张
  const result = await window.workbench.pinContext()
  if (!result.ok) {
    failure.value = result.error ?? '取钉图信息失败'
    return
  }
  if (result.data)
    applyRecord(result.data)
})

onBeforeUnmount(() => {
  window.removeEventListener('keydown', onKeyDown)
  window.removeEventListener('resize', refreshDpr)
  stopSync?.()
  stopGeometry?.()
})

function onKeyDown(event: KeyboardEvent): void {
  if (event.key !== 'Escape')
    return
  // 菜单开着时 Esc 只收菜单（收起骨架已经处理了），别顺手把钉图也关了
  if (menu.value)
    return
  void close()
}

/** 滚轮：缩放（不动点取光标）；按住 Ctrl 是调透明度 */
async function onWheel(event: WheelEvent): Promise<void> {
  const current = record.value
  if (!current)
    return
  event.preventDefault()

  const up = event.deltaY < 0

  if (event.ctrlKey) {
    await apply({
      opacity: clampPinOpacity(current.opacity + (up
        ? OPACITY_STEP
        : -OPACITY_STEP)),
    })
    return
  }

  const factor = up
    ? ZOOM_STEP
    : 1 / ZOOM_STEP
  const size = clampPinSize(
    { width: current.width * factor, height: current.height * factor },
    current.ratio,
  )
  // 光标底下那块内容缩放前后停在原位：先把光标位置换算成虚拟桌面的物理坐标
  const scale = window.devicePixelRatio || 1
  const anchor: Point = {
    x: current.x + event.clientX * scale,
    y: current.y + event.clientY * scale,
  }
  const position = zoomAround(anchor, { x: current.x, y: current.y }, { width: current.width, height: current.height }, size)
  await apply({
    x: position.x,
    y: position.y,
    width: size.width,
    height: size.height,
  })
}

async function apply(patch: Parameters<typeof window.workbench.pinState>[0]): Promise<void> {
  const result = await window.workbench.pinState(patch)
  if (result.ok && result.data)
    record.value = result.data
  else if (!result.ok)
    failure.value = result.error ?? '改钉图状态失败'
}

function onContextMenu(event: MouseEvent): void {
  menu.value = { x: event.clientX, y: event.clientY }
}

async function close(): Promise<void> {
  await window.workbench.pinClose()
}

async function copy(): Promise<void> {
  const result = await window.workbench.pinCopy()
  if (!result.ok)
    failure.value = result.error ?? '复制到剪贴板失败'
}

async function saveAs(): Promise<void> {
  const picked = await window.workbench.pickSavePath({
    title: '钉图另存为',
    defaultPath: defaultCaptureName(new Date()),
    filters: [
      {
        name: 'PNG 图片',
        extensions: ['png'],
      },
    ],
  })
  if (!picked)
    return

  const parts = splitPath(picked)
  const result = await window.workbench.pinSave(parts.dir, parts.name, false)
  if (!result.ok)
    failure.value = result.error ?? '保存失败'
}

/**
 * 适应屏幕：把窗口收回「最长边占这块屏七成」的尺寸（右键菜单里用户主动点的手动动作，
 * 不是钉出来时的自动行为——钉图出来是 1:1 原始像素）。
 *
 * 不是「恢复成原始像素」—— 记账里存的是长宽比与窗口尺寸，没有图片的原始像素尺寸；
 * 一张 4K 截图按原尺寸铺在屏幕上本来也超出屏幕。
 */
async function fitToScreen(): Promise<void> {
  const current = record.value
  if (!current)
    return
  // screen 给的是 CSS 像素，乘上缩放才是与图片同一把尺子的物理像素
  const viewport = {
    width: window.screen.width * (window.devicePixelRatio || 1),
    height: window.screen.height * (window.devicePixelRatio || 1),
  }
  // 拿一个「比屏幕大得多、但比例正确」的假图去量，量出来就是能放下的最大尺寸
  const size = fitPinSize({ width: current.ratio * 10000, height: 10000 }, viewport)
  await apply({ width: size.width, height: size.height })
}
</script>

<template>
  <div
    class="pin"
    :class="{ 'is-hover': hovering }"
    @pointerenter="hovering = true"
    @pointerleave="hovering = false"
    @wheel="onWheel"
    @contextmenu.prevent="onContextMenu"
    @dblclick="close"
  >
    <img
      v-if="imageUrl"
      class="pin__image"
      :src="imageUrl"
      :style="imageStyle"
      alt=""
      data-tauri-drag-region
      draggable="false"
      @load="onImageLoad"
      @error="onImageError"
    >

    <div v-if="failure" class="pin__failure">
      {{ failure }}
    </div>

    <PinMenu
      v-if="menu"
      :x="menu.x"
      :y="menu.y"
      @act="(name) => {
        if (name === 'copy') void copy()
        else if (name === 'save') void saveAs()
        else if (name === 'fit') void fitToScreen()
        else void close()
      }"
      @close="menu = null"
    />
  </div>
</template>

<style scoped>
.pin {
  position: relative;
  width: 100%;
  height: 100%;
  /* 底必须透明：窗口是 transparent 的，CSS 这一层再压一层底色就等于把桌面挡掉了 */
  background: transparent;
}

.pin__image {
  display: block;
  /* 精确尺寸与 image-rendering 由 imageStyle 给：1:1 时 pixelated 守住原像素，缩放后 auto 插值 */
  object-fit: fill;
  /* 拖动时不要选中 / 拖成幽灵图 */
  user-select: none;
  -webkit-user-drag: none;
}

/*
 * 悬停时描一圈边：钉图没有窗口框架，不描边就分不清边界在哪（也提示「这块可以拖」）。
 * 只描边，不影响内容。
 */
.pin.is-hover {
  outline: 1px solid rgb(64 158 255 / 90%);
  outline-offset: -1px;
}

.pin__failure {
  position: absolute;
  top: 6px;
  left: 6px;
  max-width: calc(100% - 12px);
  padding: 4px 8px;
  border-radius: 4px;
  background: rgb(160 40 40 / 94%);
  color: #fff;
  font-size: 12px;
}
</style>
