<script setup lang="ts">
import type { AppSettings } from '@/types'
/**
 * 设置 · 隐私屏：总开关与全局快捷键。
 *
 * 隐私屏是「本机黑、远程可见」（见 docs/modules/privacy-screen.md）：通过 DDC/CI 把物理
 * 显示器背光亮度降到 0，因此开始菜单、锁屏、UAC 也黑，抓屏仍拿到真实桌面；不支持 DDC/CI 的
 * 屏幕由抓屏排除的黑窗兜底。开关只注册热键，不会自己把屏幕黑掉；黑屏时按同一个热键即可退出。
 */
import { ElMessage } from 'element-plus'
import HotkeyField from '@/components/HotkeyField.vue'
import { useSettingsStore } from '@/stores/settings'

const settings = useSettingsStore()

async function save(patch: Partial<AppSettings>): Promise<void> {
  // 关掉总开关时顺手退出黑屏，免得热键没了却还黑着
  if (patch.privacyScreenEnabled === false && await window.workbench.privacyScreenActive())
    await window.workbench.togglePrivacyScreen()
  await settings.updateSettings(patch)
  // 插件注册是「先全清再逐条注册」，改完必须整批重装
  const result = await window.workbench.applyHotkeys()
  if (!result.ok)
    ElMessage.warning(result.error)
}
</script>

<template>
  <section class="pane">
    <div class="block">
      <h3 class="block__title">
        隐私屏
      </h3>

      <div class="row">
        <div class="row__text">
          <span class="row__label">启用隐私屏</span>
          <span class="row__hint">开了之后才能用快捷键或顶栏按钮开关；关闭时会自动退出当前黑屏。</span>
        </div>
        <el-switch
          :model-value="settings.settings.privacyScreenEnabled"
          size="small"
          @update:model-value="(value: unknown) => save({ privacyScreenEnabled: Boolean(value) })"
        />
      </div>

      <div class="row row--stack">
        <div class="row__text">
          <span class="row__label">隐私屏快捷键</span>
          <span class="row__hint">按一下把物理屏幕（含开始菜单与锁屏）黑掉，再按一下恢复；默认 Ctrl+Alt+B。不支持 DDC/CI 亮度的显示器仅由黑窗兜底。</span>
        </div>
        <HotkeyField
          :model-value="settings.settings.privacyScreenHotkey"
          :disabled="!settings.settings.privacyScreenEnabled"
          @update:model-value="(value: string) => save({ privacyScreenHotkey: value })"
        />
      </div>
    </div>
  </section>
</template>
