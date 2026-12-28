import { ElLoading, provideGlobalConfig } from 'element-plus'
import zhCn from 'element-plus/es/locale/lang/zh-cn'
import { createApp } from 'vue'

import { applyBootstrapTheme } from '@/bootstrap'
import SearchWindow from '@/components/SearchWindow.vue'
import { installErrorReport } from '@/error-report'
import { installSearchWorkbench } from '@/workbench/search-client'

// 独立文件搜索窗口：只装 RPC 代理，不装 store、不 initState（主窗口才是唯一写者）。
import 'element-plus/theme-chalk/dark/css-vars.css'
import '@/styles/tokens.css'
import '@/styles/global.css'
import '@/element-plus-styles'

void installSearchWorkbench().then(() => {
  applyBootstrapTheme()
  const app = createApp(SearchWindow)
  installErrorReport(app)
  provideGlobalConfig({ locale: zhCn }, app, true)
  app.use(ElLoading)
  app.mount('#app')
})
