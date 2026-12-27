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
          <span class="row__hint">按快捷键呼出置顶小面板。</span>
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
          <span class="row__hint">支持单键或组合键；Esc 收起。</span>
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
            {{ QUICK_PANEL_WIDTH_MIN }}~{{ QUICK_PANEL_WIDTH_MAX }}，也可拖面板左右边缘调整。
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

      <div class="row">
        <div class="row__text">
          <span class="row__label">简化模式</span>
          <span class="row__hint">
            项目卡只留启动 / 打包，一行两张；仅快捷面板生效。
          </span>
        </div>
        <el-switch
          :model-value="settings.settings.quickPanelSimplified"
          size="small"
          @update:model-value="(value: unknown) => save({ quickPanelSimplified: Boolean(value) })"
        />
      </div>
    </div>

    <div class="block">
      <h3 class="block__title">
        显示的卡片
      </h3>
      <p class="row__hint panel-hint">
        只影响快捷面板；顺序与高度在面板里点铅笔编辑。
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
