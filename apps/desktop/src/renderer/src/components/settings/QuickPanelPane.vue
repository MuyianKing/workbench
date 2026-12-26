<script setup lang="ts">
import type { HomeCardId } from '@workbench/appearance'
import type { AppSettings } from '@/types'
import { HOME_CARD_IDS, HOME_CARD_LABELS, QUICK_PANEL_WIDTH_MAX, QUICK_PANEL_WIDTH_MIN } from '@workbench/appearance'
/**
 * 设置 · 快捷面板：总开关、全局快捷键、面板宽度与显示哪几块卡片（见 docs/modules/quick-panel.md）。
 *
 * 卡片清单独立于首页的显示开关（从首页十块卡片里挑，至少留一块）；
 * 宽度与热键一样存本机数据文件（屏幕与机器各不相同，不进外观同步）。
 */
import { ElMessage } from 'element-plus'
import HotkeyField from '@/components/HotkeyField.vue'
import { useSettingsStore } from '@/stores/settings'

const settings = useSettingsStore()

/**
 * 只剩这一块还在显示时不允许关掉：与首页「至少留一块」同一条下限，
 * 收敛层也会兜底（见 @workbench/appearance 的 quick-panel.ts），这里先拦成禁用态。
 */
function isOnlyVisible(id: HomeCardId): boolean {
  const cards = settings.settings.quickPanelCards
  return cards.includes(id) && HOME_CARD_IDS.every(item => item === id || !cards.includes(item))
}

async function save(patch: Partial<AppSettings>): Promise<void> {
  await settings.updateSettings(patch)
}

/** 改总开关 / 快捷键后整批重装（插件注册是「先全清再逐条注册」，五条必须一起重来） */
async function saveHotkeys(patch: Partial<AppSettings>): Promise<void> {
  await settings.updateSettings(patch)
  const result = await window.workbench.applyHotkeys()
  if (!result.ok)
    ElMessage.warning(result.error)
}

function saveWidth(value: number | undefined): void {
  if (typeof value !== 'number' || !Number.isFinite(value))
    return
  void save({ quickPanelWidth: value })
}

function setCardVisible(id: HomeCardId, visible: boolean): void {
  const current = settings.settings.quickPanelCards
  const picked = new Set(current)
  if (visible)
    picked.add(id)
  else
    picked.delete(id)
  // 顺序按 HOME_CARD_IDS 固定（与收敛一致），至少留一块由禁用态与收敛兜住
  const next = HOME_CARD_IDS.filter(item => picked.has(item))
  void save({
    quickPanelCards: [...next],
  })
}
</script>

<template>
  <section class="pane">
    <div class="block">
      <h3 class="block__title">
        快捷面板
      </h3>

      <div class="row">
        <div class="row__text">
          <span class="row__label">启用快捷面板</span>
          <span class="row__hint">开了之后按快捷键把一个置顶小面板呼出来；面板里是首页那十块卡片里你在下面挑中的几块。</span>
        </div>
        <el-switch
          :model-value="settings.settings.quickPanelEnabled"
          size="small"
          @update:model-value="(value: unknown) => saveHotkeys({ quickPanelEnabled: Boolean(value) })"
        />
      </div>

      <div class="row row--stack">
        <div class="row__text">
          <span class="row__label">呼出快捷键</span>
          <span class="row__hint">
            按一下呼出 / 收起快捷面板；可直接按单个键（如 F2）或组合键，单按字母会全局占用键盘、慎选。
            呼出时按鼠标在屏幕左半边还是右半边，从那一侧滑入。面板开着时 Esc 也能收起。默认 Ctrl+Alt+Space。
          </span>
        </div>
        <HotkeyField
          :model-value="settings.settings.quickPanelHotkey"
          :disabled="!settings.settings.quickPanelEnabled"
          allow-bare
          @update:model-value="(value: string) => saveHotkeys({ quickPanelHotkey: value })"
        />
      </div>

      <div class="row">
        <div class="row__text">
          <span class="row__label">面板宽度</span>
          <span class="row__hint">
            逻辑像素，{{ QUICK_PANEL_WIDTH_MIN }}~{{ QUICK_PANEL_WIDTH_MAX }}；面板里也能拖左右边缘直接调（松手即记住）。
            卡片固定单列从上往下排，改宽度只改宽度、不重排。
          </span>
        </div>
        <el-input-number
          class="number-input"
          :model-value="settings.settings.quickPanelWidth"
          :min="QUICK_PANEL_WIDTH_MIN"
          :max="QUICK_PANEL_WIDTH_MAX"
          :step="20"
          size="small"
          controls-position="right"
          @change="saveWidth"
        />
      </div>
    </div>

    <div class="block">
      <h3 class="block__title">
        显示的卡片
      </h3>
      <p class="row__hint panel-hint">
        从首页十块卡片里挑，只影响快捷面板、与首页的显示开关互不影响；至少留一块。卡片固定单列、从上往下排，一行一块。
        卡片顺序与高度在面板里点铅笔图标编辑：拖卡片换上下顺序；高度可切固定或自适应（有自适应行时面板撑满屏幕可用高度、由自适应行平分剩余空间），
        固定高度也能拖行下缘改。
      </p>

      <div class="picks">
        <div v-for="id in HOME_CARD_IDS" :key="id" class="pick">
          <span class="pick__name">{{ HOME_CARD_LABELS[id] }}</span>
          <el-switch
            :model-value="settings.settings.quickPanelCards.includes(id)"
            size="small"
            :disabled="isOnlyVisible(id)"
            @update:model-value="(value: unknown) => setCardVisible(id, Boolean(value))"
          />
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.panel-hint {
  margin: 0 0 var(--sp-2);
}

.number-input {
  width: 128px;
  flex-shrink: 0;
}

.number-input :deep(.el-input-number__increase) {
  border-radius: 0 var(--r-sm) 0 0;
}

.number-input :deep(.el-input-number__decrease) {
  border-radius: 0 0 var(--r-sm) 0;
}

/**
 * 卡片清单：与首页卡片开关同一种小药丸格（homepage 的 setup 屏）。
 * 按宽度自动排成一行三到四个，省高度；每项一块浅底，名字在左、开关贴右。
 */
.picks {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(150px, 1fr));
  gap: var(--sp-2);
}

.pick {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--sp-3);
  min-width: 0;
  padding: 4px var(--sp-3);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  background: var(--bg-subtle);
}

.pick__name {
  min-width: 0;
  overflow: hidden;
  font-size: var(--fs-meta);
  color: var(--ink);
  text-overflow: ellipsis;
  white-space: nowrap;
}
</style>
