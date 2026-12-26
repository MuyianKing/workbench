<script setup lang="ts">
import type { ViewId } from '@workbench/appearance'
import type { Component } from 'vue'
import { backgroundVeilAlpha, cardSurfaceAlpha } from '@workbench/appearance'

import { ElMessage } from 'element-plus'
import { computed, onBeforeUnmount, onMounted } from 'vue'
import AddProjectDialog from '@/components/AddProjectDialog.vue'
import AiView from '@/components/AiView.vue'
import AppHeader from '@/components/AppHeader.vue'
import AuthInvalidDialog from '@/components/AuthInvalidDialog.vue'
import CommandDialog from '@/components/CommandDialog.vue'
import DeviceClaimDialog from '@/components/DeviceClaimDialog.vue'
import EnvView from '@/components/env/EnvView.vue'
import EtfView from '@/components/etf/EtfView.vue'
import GatewayView from '@/components/gateway/GatewayView.vue'
import GitView from '@/components/git/GitView.vue'
import KbView from '@/components/KbView.vue'
import MailView from '@/components/MailView.vue'
import NavRail from '@/components/NavRail.vue'
import NotesView from '@/components/NotesView.vue'
import ProjectDrawer from '@/components/ProjectDrawer.vue'
import ProjectGrid from '@/components/ProjectGrid.vue'
import ProjectsView from '@/components/ProjectsView.vue'
import QuickAppDialog from '@/components/QuickAppDialog.vue'
import QuitConfirmDialog from '@/components/QuitConfirmDialog.vue'
import RemoteView from '@/components/RemoteView.vue'
import SkillsView from '@/components/SkillsView.vue'
import StylesView from '@/components/StylesView.vue'
import TerminalPanel from '@/components/TerminalPanel.vue'
import TitleBar from '@/components/TitleBar.vue'
import VaultView from '@/components/VaultView.vue'
import VideoPlayer from '@/components/VideoPlayer.vue'
import VideoView from '@/components/VideoView.vue'
import WorkView from '@/components/WorkView.vue'
import { useAuthInvalid } from '@/composables/use-auth-invalid'
import { useDeviceClaim } from '@/composables/use-device-claim'
import { useMailStore } from '@/stores/mail'
import { useNavStore } from '@/stores/nav'
import { usePerksAutoStore } from '@/stores/perks-auto'
import { useProjectsStore } from '@/stores/projects'
import { useQuickPanelStore } from '@/stores/quick-panel'
import { useSettingsStore } from '@/stores/settings'
import { useUpdateStore } from '@/stores/update'
import { useWeatherStore } from '@/stores/weather'
import { useZentaoStore } from '@/stores/zentao'
import { subscribe } from '@/workbench/events'
import { takeLoadWarnings } from '@/workbench/state'

const store = useProjectsStore()
const nav = useNavStore()
const quickPanel = useQuickPanelStore()
const settings = useSettingsStore()
// 天气是顶栏问候语旁那一小段实况：启动时取一次、之后按自己的间隔续（只在填了城市时才出网）
const weather = useWeatherStore()
// 邮件的后台监视也是启动就绪的常驻事：账户清单交给 Rust 每 30 分钟查一轮（stores/mail.ts）
const mail = useMailStore()
// 禅道的后台检查同理：到点由 Rust 唤醒，取数 / 比新增 / 弹通知在 store 里（stores/zentao.ts）
const zentao = useZentaoStore()
// 福利自动跑：启动后问一次、之后每十分钟问一次；该不该跑由 Rust 按自然日与夜间窗口判断
const perksAuto = usePerksAutoStore()
// 设备认领向导：重装后检测到新 id + 仓库里有旧设备时弹一次（只安装版，内部判 DEV）
const deviceClaim = useDeviceClaim()
// 应用更新：启动时静默检查一次，有新版在顶栏圆点与设置·关于里提示
const update = useUpdateStore()

/**
 * 页面清单：id 在 packages/appearance/src/views.ts 里登记，这里给出对应的组件。
 *
 * 换页不用路由 —— KeepAlive 包住 <component :is>，切走的页面留在内存里，
 * 各页的滚动位置（首页三栏、项目页的网格）因此不会在来回切时丢掉。
 */
const VIEWS: Record<ViewId, Component> = {
  home: ProjectGrid,
  projects: ProjectsView,
  work: WorkView,
  notes: NotesView,
  skills: SkillsView,
  kb: KbView,
  ai: AiView,
  gateway: GatewayView,
  vault: VaultView,
  mail: MailView,
  styles: StylesView,
  video: VideoView,
  etf: EtfView,
  git: GitView,
  env: EnvView,
  remote: RemoteView,
}

const currentView = computed(() => VIEWS[nav.activeView])

/**
 * 工作区背景铺在整个窗口上，而不是只在某一页上。
 *
 * 左侧导航栏与顶部两条栏（标题栏 / 欢迎语）浮在它上面，具体怎么处理由「顶部样式」决定
 * （见 global.css 的 .top-* 与设置里的 topBarStyle）：壁纸因此能从窗口顶边一路铺下来，
 * 而不是在工具栏下沿突然开始。
 *
 * 背景交给 CSS 变量、最终画在 .app 自己的 background 上：
 * 它天然画在所有子元素之下（层级最低），既不占布局、也不接鼠标事件。
 * 图片是后端授权、由 webview 按 asset 协议自己读的 URL（见适配层的 assetUrl），不是解码后的 data URL。
 */
const appStyle = computed(() => {
  const style: Record<string, string> = {
    '--ws-image': settings.backgroundImage
      ? `url("${settings.backgroundImage}")`
      : 'none',
    // 图片越浓，蒙版越淡
    '--ws-veil-alpha': String(backgroundVeilAlpha(settings.backgroundOpacity)),
    // 卡片底色浓度：面板（.panel）与项目卡拼 rgba 用，跟手渲染靠 store 里的 cardOpacity
    '--card-alpha': String(cardSurfaceAlpha(settings.cardOpacity)),
    /**
     * 卡片间距（px）：栏间、栏内卡片之间、项目页网格之间共用这一个值，
     * 导航栏这张卡片的四周留白也取它 —— 所以定义在 .app 上，全窗口一处来源。
     */
    '--card-gap': `${settings.cardGap}px`,
  }

  return style
})

let offQuickPanelToggle: (() => void) | null = null
let offQuickPanelClosed: (() => void) | null = null

onMounted(() => {
  // 快捷面板是独立窗口：主窗口只负责热键切换与开关状态复位，界面完全不受它影响
  offQuickPanelToggle = window.workbench.onQuickPanelToggle(() => quickPanel.togglePanel())
  offQuickPanelClosed = window.workbench.onQuickPanelClosed(() => quickPanel.handleHostClosed())
  // 启动时数据文件读不出来（且已按空数据起来）：把原因与坏文件备份位置告诉用户，
  // 别让人以为"项目凭空没了"。提示条在挂载后才弹，确保窗口看得见。
  for (const message of takeLoadWarnings())
    ElMessage.warning(message)
  void store.init()
  // 启动时对一次 OAuth 凭据失效标记（只读，不联网），失效则弹窗引导重新登录
  const authInvalid = useAuthInvalid()
  void authInvalid.check()
  window.workbench.onSyncFailed(() => void authInvalid.check())
  subscribe('authChanged', () => void authInvalid.check())
  // 设备认领检测挂在项目数据 init 之后：它要读设置里的仓库地址与设备列表，不能挡住启动
  void deviceClaim.check()
  weather.start()
  mail.startWatch()
  zentao.startWatch()
  perksAuto.startWatch()
  // 开发态（Vite dev）不检查更新：target/debug 的产物会被更新器当成安装目录，Rust 侧也会拒绝
  if (!import.meta.env.DEV)
    void update.startSilentCheck()
  // 截图失败（抓屏 / 铺遮罩出错）：那是工作线程里跑的动作，没有别的地方能报回来。
  // Rust 会先把窗口唤出来再推这条事件，所以提示条一定冒在一个看得见的窗口上
  window.workbench.onCaptureFailed(message => ElMessage.error(message))
  // 语音识别（热键触发）：字已实时打进输入框、也在剪贴板里，成功不弹提示（噪音）；
  // 失败如实报出来，否则用户不知道为什么没出字
  window.workbench.onAsrError(({ message }) => ElMessage.error(message))
})

onBeforeUnmount(() => {
  offQuickPanelToggle?.()
  offQuickPanelClosed?.()
})
</script>

<template>
  <div class="app" :class="`top-${settings.settings.topBarStyle}`" :style="appStyle">
    <!--
      顶部两条栏包成一块、通宽：毛玻璃要整块画一次，逐行各画一遍会在行与行之间露出接缝。
      导航栏在它下面才开始，所以也进不了这条带子（进去就把玻璃块切成两块了）。
    -->
    <div class="topbar">
      <TitleBar />
      <AppHeader />
    </div>

    <!-- 导航栏从顶栏下沿起、一直到底；终端留在内容列里，不横跨导航栏。
         收起 / 展开由顶栏的折叠按钮驱动（外观设置 navHidden），过渡动画在 NavRail 自己身上 -->
    <div class="shell">
      <NavRail />

      <div class="content">
        <KeepAlive>
          <component :is="currentView" />
        </KeepAlive>

        <!-- 终端按项目组织，从哪一页启动都能看日志，所以不随页面切换；
             它悬浮在内容之上、不占布局，页面不会被挤上去 -->
        <TerminalPanel />
      </div>
    </div>

    <ProjectDrawer />
    <AddProjectDialog />
    <QuickAppDialog />
    <CommandDialog />
    <QuitConfirmDialog />
    <DeviceClaimDialog />
    <AuthInvalidDialog />

    <!--
      视频播放器本体是全局单例（与终端面板同一层、不随换页切换）：在视频页时它传送进
      视频页的画布，切到别的页就缩成悬浮小窗（画中画）继续播 —— 元素不重建，播放不断。
    -->
    <VideoPlayer />
  </div>
</template>

<style scoped>
.app {
  height: 100%;
  display: grid;
  /**
   * 一列 `minmax(0, 1fr)`：**不许里面的内容把这一列顶宽**。
   * 顶栏里有不换行的长内容（布局编辑那行提示语），列宽交给内容决定的话，窗口一窄整条顶栏
   * 就横着溢出窗外，右侧那几颗按钮一起被推出去、点都点不着。下面 `.shell` 同理。
   */
  grid-template-columns: minmax(0, 1fr);
  /* 顶部整条栏（标题栏 + 欢迎语通宽）/ 下面「导航栏 + 内容列」*/
  grid-template-rows: auto minmax(0, 1fr);
  overflow: hidden;

  /**
   * 两层：用户选的背景图 → 蒙版。画布本身保持平铺，不再叠加任何顶部光晕。
   * 图片是纯绘制层：不占布局、不接事件、画在所有子元素之下，所以不需要 z-index。
   */
  background-color: var(--bg-canvas);
  /**
   * 蒙版颜色在 .app 自己身上拼：--ws-veil-alpha 是行内覆盖的（浓淡滑块），
   * 写进 :root 的 var() 链会因为「自定义属性在计算值阶段就已替换」而拿不到这个覆盖。
   */
  --ws-veil: rgba(var(--ws-veil-rgb), var(--ws-veil-alpha));
  background-image:
    linear-gradient(var(--ws-veil), var(--ws-veil)),
    var(--ws-image, none);
  background-size: auto, cover;
  background-position: center;
  background-repeat: no-repeat;
}

/** 顶栏以下：左边导航栏（宽度由它自己撑）、右边内容列 */
.shell {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr);
  min-height: 0;
}

/**
 * 内容列：当前页面（吃掉整列高度）；终端面板悬浮在它之上（绝对定位），不进网格流、不占行。
 * 多出来的子元素会凭空多出一行，所以弹窗一律留在 .app 上（它们是 fixed 定位，不进网格流）。
 *
 * 列定义必须显式带 `minmax(0, 1fr)`（同 `.app` / `.topbar`）：隐式的 `auto` 列会按子元素的
 * 最小宽度撑开，终端日志里只要有一段估宽的东西（曾经是分块的 intrinsic 宽度），
 * 整列就被顶得比窗口还宽、右侧被裁掉。position: relative 是终端绝对定位的包含块。
 */
.content {
  position: relative;
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  grid-template-rows: minmax(0, 1fr);
  min-width: 0;
  min-height: 0;
}

/**
 * 顶部两条栏各自的固定高度还在这里给：两个组件都没有自己写高度，
 * 原来靠 .app 的网格行撑着，包进容器后由容器接管。
 */
.topbar {
  display: grid;
  /* 同上：里面的东西再长也不许把这一列顶宽（否则顶栏会溢出窗外） */
  grid-template-columns: minmax(0, 1fr);
  grid-template-rows: var(--h-titlebar) var(--h-header);
  min-width: 0;
  /* 通宽：导航栏是从它下沿才开始的一列，不在这一层 */
  /**
   * 抬到页面内容之上。必须显式抬这一手：
   * 「毛玻璃」那档的 backdrop-filter 会给 .topbar 造一个层叠上下文，而画布上的卡片是
   * 定位元素（position: relative、z-index: auto，见 BoardCard / ProjectCard），按树序
   * 排在 .topbar 之后 —— 不抬的话，卡片整块会盖在顶栏上面；卡片本身还是半透明的
   * （卡片不透明度），两层就叠成「顶栏透底」的样子。
   */
  position: relative;
  z-index: 10;
}
</style>
