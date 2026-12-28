import { ElLoading, provideGlobalConfig } from 'element-plus'
import zhCn from 'element-plus/es/locale/lang/zh-cn'
import { createPinia } from 'pinia'
import { createApp } from 'vue'

import App from './App.vue'
import { applyBootstrapTheme } from './bootstrap'
import { installErrorReport } from './error-report'
import { cleanupQoderResidue, initState, installTauriWorkbench } from './workbench'
import { installQuickPanelHost } from './workbench/quick-panel-host'
import { installSearchHost } from './workbench/search-host'
// Element Plus 按需引入：模板里的 <el-*> 由 vite.config.ts 的 Components 插件在编译期逐个换成
// 单组件 import（连同该组件的 css），整包的 dist/index.css 不再引。剩下插件管不到的那几样
// （命令式 API 与 v-loading 的样式）集中在 element-plus-styles.ts。
import './element-plus-styles'

// Element Plus 的暗色变量表必须在我们的 tokens 之前，:root[data-theme='dark'] 才能盖住它
import 'element-plus/theme-chalk/dark/css-vars.css'
import './styles/tokens.css'
import './styles/global.css'

// 先装后端适配层，再取首屏快照：getBootstrap 是同步读 window 上的注入值，
// 顺序反了会读到 undefined，第一帧就会闪一次默认外观
installTauriWorkbench()
// 快捷面板与文件搜索都是独立窗口：主窗口这侧装工作台 RPC 代理（调用由这里真正的适配层执行、事件镜像过去）
installQuickPanelHost()
installSearchHost()
applyBootstrapTheme()

const app = createApp(App).use(createPinia())
// 渲染层未捕获异常收进 Rust 的 error.log：渲染层没有 stderr，正式版控制台之外一片空白
installErrorReport(app)
// 与原先 `app.use(ElementPlus, { locale: zhCn })` 等价的那一半：第三个参数是「全局」，
// 少了它 ElMessage / ElMessageBox 这类在组件树外创建的实例读不到 locale（按钮会变英文）。
provideGlobalConfig({ locale: zhCn }, app, true)
// v-loading：指令不是组件，这一版的组件插件不处理，得当作插件显式装上
// （它同时注册 $loading 服务，本应用不用）。
app.use(ElLoading)

// 磁盘数据是异步的，等它就绪再 mount。放进 finally 是为了让读取失败也能出界面
// （届时 store 各自退回默认值，界面是空的但能用，而不是一片白）。
// Electron 版是主进程先 loadData 再建窗口，这里等价地等一次。
void initState().finally(() => {
  app.mount('#app')
  // 残留进程清理不在主进程这边做：它要排在启动时的端口探测之前，
  // 编排跟着项目 store 的 init 走（见 stores/projects.ts），别在这里再起一份。
  // 旧版本 Qoder 残留的一次性清理：不挡启动，失败只在控制台留一句，不弹提示打扰用户。
  void cleanupQoderResidue().then((result) => {
    if (!result.ok)
      console.warn(result.error)
  })
})
