/**
 * 随包 highlight.js 的按需加载器（Git 页「全文」视图的语法高亮用）。
 *
 * 高亮库不是新引的依赖：安装包里已经带了 Vditor 那份 `highlight.min.js`
 * （`public/vditor/dist/js/highlight.js/highlight.min.js`，构建期由
 * `scripts/sync-vditor-assets.mjs` 复制进产物），这里按 `BASE_URL` 原地取用 ——
 * 不新增依赖、不增加包体积、也不出网（CSP 的 `script-src 'self'` 放行同源本地脚本）。
 *
 * 首次用到才加载；加载结果缓存同一个 Promise，失败回 `null`，调用方回落成纯文本显示，
 * 不弹错。Vditor 自己也可能已经加载过同一份脚本，先看 `window.hljs`。
 */

/** 用到的两个方法与 Vditor 声明的 `Window['hljs']` 一致，类型直接复用它（别另声明一份，会撞 TS2687） */
export type Highlighter = Window['hljs']

const SCRIPT_PATH = 'vditor/dist/js/highlight.js/highlight.min.js'

let loading: Promise<Highlighter | null> | null = null

/** 取随包高亮器；拿不到（资源缺失 / 脚本报错）回 `null`，调用方按纯文本显示 */
export function loadHighlighter(): Promise<Highlighter | null> {
  if (window.hljs)
    return Promise.resolve(window.hljs)
  if (loading)
    return loading
  loading = new Promise((resolve) => {
    const script = document.createElement('script')
    script.src = `${import.meta.env.BASE_URL}${SCRIPT_PATH}`
    script.async = true
    script.onload = () => resolve(window.hljs ?? null)
    script.onerror = () => {
      script.remove()
      resolve(null)
    }
    document.head.appendChild(script)
  })
  return loading
}
