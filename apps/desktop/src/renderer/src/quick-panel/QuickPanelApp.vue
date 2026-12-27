<script setup lang="ts">
import { nextTick, onBeforeUnmount, onMounted, ref } from 'vue'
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

const quick = useQuickPanelStore()
const settings = useSettingsStore()
const projects = useProjectsStore()

const prepared = ref(false)
const epoch = ref(0)
let preparing: Promise<void> | null = null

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
  <div class="quick-panel-root" :style="{ '--card-alpha': quick.cardAlpha }">
    <QuickPanel v-if="prepared" :key="epoch" />
    <!-- 卡片里能打开的几个弹层 / 抽屉也挂在这扇窗里（全走代理工作台） -->
    <ProjectDrawer />
    <QuickAppDialog />
    <CommandDialog />
  </div>
</template>

<style scoped>
.quick-panel-root {
  height: 100%;
  min-height: 0;
}
</style>
