import { ElLoading, provideGlobalConfig } from 'element-plus'
import zhCn from 'element-plus/es/locale/lang/zh-cn'
import { createPinia } from 'pinia'
import { createApp } from 'vue'

import { applyBootstrapTheme } from '@/bootstrap'
import { installErrorReport } from '@/error-report'
import { installQuickPanelWorkbench } from '@/workbench/quick-panel-client'
import QuickPanelApp from './QuickPanelApp.vue'

// 独立快捷面板窗口：与主窗口 / ball / asr 同一套规矩 —— 只装适配层（这里是 RPC 代理），
// 不装主窗口那套 store 的就地写盘路径；卡片数据经代理回主窗口执行（见 quick-panel-client.ts）。
import 'element-plus/theme-chalk/dark/css-vars.css'
import '@/styles/tokens.css'
import '@/styles/global.css'
import '@/element-plus-styles'

void installQuickPanelWorkbench().then(() => {
  applyBootstrapTheme()
  const app = createApp(QuickPanelApp).use(createPinia())
  installErrorReport(app)
  provideGlobalConfig({ locale: zhCn }, app, true)
  app.use(ElLoading)
  app.mount('#app')
})
