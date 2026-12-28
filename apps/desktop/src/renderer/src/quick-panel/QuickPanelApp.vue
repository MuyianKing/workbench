<script setup lang="ts">
import { backgroundVeilAlpha } from '@workbench/appearance'
import { computed, nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
import CommandDialog from '@/components/CommandDialog.vue'
import ProjectDrawer from '@/components/ProjectDrawer.vue'
import QuickAppDialog from '@/components/QuickAppDialog.vue'
import QuickPanel from '@/components/QuickPanel.vue'
import { useProjectsStore } from '@/stores/projects'
import { useQuickPanelStore } from '@/stores/quick-panel'
import { useSettingsStore } from '@/stores/settings'
/**
 * 独立快捷面板窗口的根组件。
 *
 * 窗口由 Rust 预热隐藏；收到 `quick-panel:enter` 后先把数据刷新一遍（首次初始化 store，
 * 之后每次刷新 + 重挂卡片），画好一帧再回 `quick_panel_view_ready`，Rust 才显示并滑入窗口。
 * 收到 `quick-panel:leave` 切到收起态（不再接指针，窗口滑出）；滑出屏外后窗口被隐藏，组件本身保留到下次复用。
 */
import { invoke, listen } from '@/workbench/bridge'

const settings = useSettingsStore()
const projects = useProjectsStore()
const quick = useQuickPanelStore()

const prepared = ref(false)
const epoch = ref(0)
let preparing: Promise<void> | null = null

/** 与首页 App.vue 同一套背景：同一张壁纸 + 同一层画布色蒙版，浓淡由设置同步 */
const appStyle = computed(() => ({
  '--card-alpha': quick.cardAlpha,
  '--ws-image': settings.backgroundImage
    ? `url("${settings.backgroundImage}")`
    : 'none',
  '--ws-veil-alpha': String(backgroundVeilAlpha(settings.backgroundOpacity)),
  '--ws-veil': 'rgba(var(--ws-veil-rgb), var(--ws-veil-alpha))',
}))

/** 取数 → 重挂卡片；同一时刻只跑一份（Rust 就绪握手期间可能重发 enter） */
function prepare(): Promise<void> {
  if (preparing)
    return preparing
  preparing = (async () => {
    if (!prepared.value) {
      await projects.initPanel()
      prepared.value = true
    }
    else {
      await settings.loadAppearance()
      await projects.refreshPanel()
    }
    quick.enterPanel()
    epoch.value += 1
    await nextTick()
  })()
  return preparing.finally(() => {
    preparing = null
  })
}

const offs: Array<() => void> = []

onMounted(() => {
  offs.push(listen<void>('quick-panel:enter', () => {
    void prepare()
      .catch(error => console.error('[quick-panel] 准备面板失败', error))
      .finally(() => {
        void invoke('quick_panel_view_ready')
      })
  }))
  offs.push(listen<void>('quick-panel:leave', () => {
    quick.leavePanel()
  }))
})

onBeforeUnmount(() => {
  for (const off of offs.splice(0))
    off()
})
</script>

<template>
  <div class="quick-panel-root" :style="appStyle">
    <QuickPanel v-if="prepared" :key="epoch" />
    <!-- 卡片里能打开的几个弹层 / 抽屉也挂在这扇窗里（全走代理工作台） -->
    <ProjectDrawer />
    <QuickAppDialog />
    <CommandDialog />
  </div>
</template>

<style scoped>
.quick-panel-root {
  position: relative;
  height: 100%;
  min-height: 0;
  border-radius: var(--r-lg);
  overflow: hidden;
  /* 与首页 .app 同一层：壁纸 + 画布色蒙版，卡片底下的毛玻璃隔着它磨 */
  background-color: var(--bg-canvas);
  background-image:
    linear-gradient(var(--ws-veil), var(--ws-veil)),
    var(--ws-image, none);
  background-size: auto, cover;
  background-position: center;
  background-repeat: no-repeat;
}
</style>
