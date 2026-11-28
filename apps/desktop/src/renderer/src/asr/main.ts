import { createApp } from 'vue'

import { installTauriWorkbench } from '@/workbench'
import AsrIndicatorApp from './AsrIndicatorApp.vue'

import '@/styles/tokens.css'

// 与 ball / pin / capture 一致：只装适配层，不装 Pinia、不 initState。
// 窗口显隐归 Rust（asr_indicator.rs）；胶囊动画与模式切换由 120ms 轮询 asr_indicator_state 驱动。
// 安装失败不能静默：适配层装不上 = 组件轮询全死（真机"没动画"排查过一轮），
// 这里用原始 invoke 直接把异常写进 error.log，绕过可能缺失的 window.workbench。
try {
  installTauriWorkbench()
}
catch (err) {
  void window.__TAURI_INTERNALS__?.invoke?.('frontend_error', {
    message: `[asr-indicator] 适配层安装失败：${String(err)}`,
  })
}
createApp(AsrIndicatorApp).mount('#asr')
