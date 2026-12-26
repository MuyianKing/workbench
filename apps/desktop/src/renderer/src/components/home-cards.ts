import type { HomeCardId } from '@workbench/appearance'
import type { Component } from 'vue'
import ActionsPanel from '@/components/ActionsPanel.vue'
import ActivityGraph from '@/components/ActivityGraph.vue'
import CommandPanel from '@/components/CommandPanel.vue'
import HomeProjectsPanel from '@/components/HomeProjectsPanel.vue'
import LocalServicesPanel from '@/components/LocalServicesPanel.vue'
import NewsPanel from '@/components/NewsPanel.vue'
import QuickLaunch from '@/components/QuickLaunch.vue'
import SystemPanel from '@/components/SystemPanel.vue'
import TodayWorkPanel from '@/components/TodayWorkPanel.vue'
import TokenPanel from '@/components/TokenPanel.vue'

/**
 * 首页十块卡片各自画什么：首页画布（HomeBoard）与快捷面板（QuickPanel）共用这一份映射。
 *
 * 名字（设置里的卡片清单、编辑态标签）取 `@workbench/appearance` 的 HOME_CARD_LABELS，
 * 这里只管「id → 组件」，避免两处各写一遍漏掉一块卡片。
 */
export const HOME_CARD_COMPONENTS: Record<HomeCardId, Component> = {
  activity: ActivityGraph,
  token: TokenPanel,
  system: SystemPanel,
  recent: HomeProjectsPanel,
  actions: ActionsPanel,
  quick: QuickLaunch,
  commands: CommandPanel,
  work: TodayWorkPanel,
  news: NewsPanel,
  services: LocalServicesPanel,
}
