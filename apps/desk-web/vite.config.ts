import { resolve } from 'node:path'

/**
 * 网页控制端（C 方案最小版）。
 *
 * 页面脚本直接复用桌面渲染层的上游控制端文件（`@viewer` 指向
 * `apps/desktop/src/renderer/src/remote-viewer`），这里只提供入口 HTML 与
 * `window.ppdesk` 的浏览器桥（src/bridge.ts + src/session.ts + src/spake2.ts）。
 *
 * 不 import `defineConfig`：本包不在 pnpm 依赖里单独装 vite，直接导出配置对象即可。
 */
export default {
  root: resolve(import.meta.dirname),
  resolve: {
    alias: {
      '@viewer': resolve(import.meta.dirname, '../desktop/src/renderer/src/remote-viewer'),
    },
  },
  base: './',
  build: {
    outDir: resolve(import.meta.dirname, 'dist'),
    emptyOutDir: true,
    rollupOptions: {
      input: {
        main: resolve(import.meta.dirname, 'index.html'),
        viewer: resolve(import.meta.dirname, 'viewer.html'),
      },
    },
  },
  server: {
    port: 5275,
    strictPort: true,
    fs: {
      allow: [
        resolve(import.meta.dirname, '../..'),
      ],
    },
  },
}
