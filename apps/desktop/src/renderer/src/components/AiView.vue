<script setup lang="ts">
import type { AiImage, AiPreviewState, AiPreviewTarget } from '@workbench/ai'
import { ArrowDown, Download, Expand, Fold, Folder, FolderAdd, FolderOpened, MagicStick, Plus, Share } from '@element-plus/icons-vue'
import { AI_IMAGE_MAX, AI_PREVIEW_MAX_BINARY_CHARS, AI_PREVIEW_MAX_CHARS, htmlImageSrcs, resolveAiPreview } from '@workbench/ai'
import { markdownImages } from '@workbench/core'
import { noteRootName } from '@workbench/notes'
/**
 * AI 助手页：一个**通用的 agent 控制台** —— 左栏挑一段会话，右栏跟它说下去。
 *
 * 版式是**左树右对话**（与笔记页、视频页同一副分栏，宽度也住 theme.json 的 `aiTreeWidth`）：
 * 左栏能整栏收起（theme.json 的 `aiTreeCollapsed`）：收起的开关平常就在左栏底部那一行，
 * 树收起来之后那一行跟着没了，右栏左上角会浮出一颗「展开」（与视频页同一套做法）。
 *
 *  - **左栏**：项目 → 会话的两层树（`AiSessionTree`）。第一层是项目（一个工作目录），
 *    第二层是这个目录下的会话；行上那两颗按钮是「在这个目录里起一段新的」与「删除」。
 *    顶上那颗「+」也是**起一段新的**（不挑目录，接着最近用过的那个）。
 *    底部那一行是两个不跟会话走的入口：**技能**（装卸与开关的管理弹窗）与**收起整栏**。
 *  - **右栏**：挑中一个会话就是**控制台** —— 上面是这段对话（历史 + 这一轮，自己往下滚），
 *    下面还是那一栏目录与分支 + composer（跑着的时候那颗按钮就是停止）。
 *    没挑中会话时是**起始那一屏**（一段会话都还没有，或者刚点了「+」）：一句居中的开场白，
 *    下面先是目录与分支那一行（**不进 composer 的玻璃面**，最近目录在那颗目录键的下拉里），
 *    再是同一条 composer —— 没选目录也画：发送按钮按不动，悬停里说差什么；会话在发出
 *    第一句时才建（见 stores/ai.ts 的 run）。
 *    **两屏都没有顶部工具条**：标题、目录那些要么与导航栏重复、要么下面那一栏已经说了。
 *
 * **页面不摆提示行**（说明、还差什么）：这个应用是给作者自己用的，页面上把控件本身
 * 已经说清的事再讲一遍就是噪音。缺什么由 composer 自己的 `blocking` 说，而它只出现在
 * 发送按钮的悬停里；问候在顶栏那一行（见 HomeGreeting），起始屏这句开场白不再重复时段。
 *
 * 页面自己只做编排与状态呈现：会话的增删选、起进程、读历史、停止都在 stores/ai.ts，
 * 模型与档位那两个下拉直接写设置（行为记忆，下次打开还是它）。**输入框里那句指令与贴上的
 * 图归这一页持有**（composer 经事件报上来，页面转给 store 跑一轮），位置栏那格 git 分支的
 * 探测也是这一页自己的显示（store 只留着「当前盯着的目录」那一位）。
 */
import { computed, onMounted, ref, watch } from 'vue'
import AiComposer from '@/components/AiComposer.vue'
import AiLocationBar from '@/components/AiLocationBar.vue'
import AiModelDialog from '@/components/AiModelDialog.vue'
import AiPreviewPane from '@/components/AiPreviewPane.vue'
import AiRunPanel from '@/components/AiRunPanel.vue'
import AiSessionTree from '@/components/AiSessionTree.vue'
import AiSkillDialog from '@/components/AiSkillDialog.vue'
import PanelResizer from '@/components/PanelResizer.vue'
import { basenameOf } from '@/format'
import { notifyWarning } from '@/notify'
import { useAiStore } from '@/stores/ai'
import { useAiSkillsStore } from '@/stores/ai-skills'
import { useSettingsStore } from '@/stores/settings'
import { aiRepoState } from '@/workbench/ai'

const ai = useAiStore()
const skills = useAiSkillsStore()
const settings = useSettingsStore()
const modelVisible = ref(false)
const skillVisible = ref(false)

/**
 * 输入框里那句话与贴上的图：**这一页自己的视图态**（composer 只是那条输入框）——
 * 两屏各有一条 composer 实例，状态放这层才换屏不丢；换页回来还在是 KeepAlive 的事，
 * 重启不保留（与从前放 store 里同一条口径）。
 */
const instruction = ref('')
const images = ref<AiImage[]>([])

/**
 * 收下 composer 报上来的几张图：超量的当场说清楚（**别攒着让用户以为发出去了** ——
 * 模型收不到的那种，Pi 会把它换成一句「图被略去」的占位）。
 */
function addImages(incoming: AiImage[]): void {
  const room = AI_IMAGE_MAX - images.value.length
  if (room <= 0) {
    notifyWarning(`一条消息最多贴 ${AI_IMAGE_MAX} 张图`)
    return
  }
  images.value = [
    ...images.value,
    ...incoming.slice(0, room),
  ]
  if (incoming.length > room) {
    notifyWarning(`一条消息最多贴 ${AI_IMAGE_MAX} 张图，多出来的没收`)
  }
}

/** 删掉贴上的第几张（缩略图角上那颗 ×） */
function removeImage(at: number): void {
  images.value = images.value.filter((_, index) => index !== at)
}

/**
 * composer 报上来的「发这句」：转给 store 跑一轮。store 说收下了（校验过了、会话有着落了）
 * 才清空输入框与图 —— 没收下的那一次输入原样留着，用户改一改还能再发。
 */
async function send(text: string, attached: AiImage[]): Promise<void> {
  const accepted = await ai.run({ text, images: attached })
  if (accepted) {
    instruction.value = ''
    images.value = []
  }
}

/** 起始屏那颗目录按钮的下拉：选最近用过的目录，或者去挑一个新的（挑完只记下来，会话发出第一句才建） */
function onLandingDir(command: string): void {
  if (command === 'pick')
    void ai.pickNewDir()
  else if (command)
    ai.setNewDir(command)
}

/**
 * 位置那一栏那格 git 分支（只读探测，页面自己的显示）：探不到不是错误 ——
 * 没仓库、没装 git 都照常干活，那一截只是不显示。
 */
const repoBranch = ref('')

/** 探一次位置那一栏说的那个目录的分支；没目录或探不到就清空（那截不显示） */
async function refreshRepo(): Promise<void> {
  const dir = ai.watchedDir
  if (!dir) {
    repoBranch.value = ''
    return
  }
  const state = await aiRepoState(dir)
  repoBranch.value = state.ok && state.data?.isRepo
    ? (state.data.branch ?? '')
    : ''
}

// 位置那一栏说的那个目录换了（换会话、或在起始那一屏换目录）：看那个目录的分支
watch(
  () => ai.watchedDir,
  () => {
    void refreshRepo()
  },
)

/** 文件名（Tab 与预览标题上只放它，全路径在链接那行的悬停里） */
function fileNameOf(path: string): string {
  return basenameOf(path)
}

/**
 * 右侧预览栏：**一个文件一个 Tab**（`previews` 按点开顺序排，`activeKey` 是当前那张）。
 * 一张都不剩时整栏收起，对话占满整行。宽度不落盘，重启回默认。
 */
const previews = ref<AiPreviewState[]>([])
const activeKey = ref('')
const previewWidth = ref(420)

watch(
  () => ai.activeId,
  () => {
    // 文件是相对那段对话的目录解析的：换会话（换目录）就整栏收掉
    previews.value = []
    activeKey.value = ''
  },
)

/** 预览栏宽度钳位：280 起步，另一头给对话区留出能读的一截 */
function clampPreviewWidth(width: number): number {
  const min = 280
  const max = Math.max(min, window.innerWidth - 640)
  return Math.min(Math.max(Math.round(width), min), max)
}

/** 关掉一张 Tab：关的是当前那张就挪到邻居（右边优先，没有才左边） */
function closePreview(key: string): void {
  const index = previews.value.findIndex(state => state.key === key)
  if (index < 0)
    return
  previews.value.splice(index, 1)
  if (activeKey.value !== key)
    return
  const next = previews.value[index] ?? previews.value[index - 1]
  activeKey.value = next?.key ?? ''
}

/**
 * 点开回答里的一个文件（站内链接或结果区「产物」那行）：相对地址对到会话工作目录
 * （resolveAiPreview，解析口径都在那）。同一个文件已有 Tab 就摊开它并**重读一遍**
 * （内容可能被这轮对话改掉了）；没有就开一张新 Tab 再取内容 —— 取数见 loadInto，
 * 各 Tab 互不干扰，中途关掉的就让它留在半路。
 */
function openPreview(href: string): void {
  const session = ai.activeSession
  if (!session)
    return

  const target = resolveAiPreview(href, session.dir)
  const key = target.ok
    ? `${target.kind}:${target.path}`
    : href

  const existing = previews.value.find(state => state.key === key)
  if (existing) {
    activeKey.value = key
    if (target.ok)
      void loadInto(existing, target, session.dir)
    return
  }

  previews.value.push({
    key,
    href,
    name: target.ok
      ? fileNameOf(target.path)
      : href,
    kind: target.ok ? target.kind : 'text',
    loading: target.ok,
    error: target.ok ? '' : target.reason,
    text: '',
    binary: '',
    imageUrl: '',
    imageSrcs: {},
  })
  activeKey.value = key
  if (!target.ok)
    return
  // **从数组里取回响应式代理**再交给 loadInto —— 直接改 push 进去的那个原始对象
  // 一帧都不会触发更新（「正在打开…」就是这么卡死的），响应式数组读出来的代理才会
  const stored = previews.value.find(entry => entry.key === key)
  if (stored)
    void loadInto(stored, target, session.dir)
}

/** 取一份文件的内容摊进它的 Tab；每份状态只由自己的 loadInto 写，连点几个文件各走各的 */
async function loadInto(state: AiPreviewState, target: AiPreviewTarget, dir: string): Promise<void> {
  const alive = () => previews.value.includes(state)
  state.loading = true
  state.error = ''

  if (target.kind === 'image') {
    const image = await window.workbench.allowPreviewImage(target.path)
    if (!alive())
      return // Tab 已被关掉，过期的不写回
    state.loading = false
    if (image.ok)
      state.imageUrl = image.data?.url ?? ''
    else state.error = image.error ?? '图片打不开'
    return
  }

  // docx / pptx / Excel：zip 或 BIFF 容器，文本通道读不了，走 base64 交渲染库解
  if (target.kind === 'docx' || target.kind === 'pptx' || target.kind === 'sheet') {
    const file = await window.workbench.readBinaryFile(target.path)
    if (!alive())
      return
    state.loading = false
    if (!file.ok) {
      state.error = file.error ?? '读取失败'
      return
    }
    const binary = file.data ?? ''
    if (binary.length > AI_PREVIEW_MAX_BINARY_CHARS) {
      state.error = '文件太大，打不开预览'
      return
    }
    state.binary = binary
    return
  }

  const file = await window.workbench.readTextFile(target.path)
  if (!alive())
    return
  state.loading = false
  if (!file.ok) {
    state.error = file.error ?? '读取失败'
    return
  }
  const text = file.data ?? ''
  if (text.length > AI_PREVIEW_MAX_CHARS) {
    state.error = '文件太大，打不开预览'
    return
  }
  if (target.kind === 'text') {
    state.text = text
    return
  }

  // markdown / html：正文里的相对图片挨个授权再回填地址（与工作区背景图同一条 asset 边界）
  const srcs: Record<string, string> = {}
  for (const src of target.kind === 'markdown'
    ? markdownImages(text)
    : htmlImageSrcs(text)) {
    const image = resolveAiPreview(src, dir)
    if (!image.ok || image.kind !== 'image')
      continue
    const allowed = await window.workbench.allowPreviewImage(image.path)
    if (!alive())
      return
    if (allowed.ok)
      srcs[src] = allowed.data?.url ?? ''
  }
  if (!alive())
    return
  state.text = text
  state.imageSrcs = srcs
}

onMounted(() => {
  void ai.init()
  // 技能那两条根在页面一进来就扫一遍：composer 那颗 chip 与候选那一列都要有东西可挑
  void skills.ensure()
  // 分支那格也是这一页自己的显示：进来先探一次，目录换了由上面那个 watch 跟
  void refreshRepo()
})

/**
 * 两栏的宽度：左栏是主题里存的那个值（与笔记 / 视频页同一套做法）。列宽用 auto ——
 * 宽度长在左栏自己身上（见样式），收起时它过渡到 0，auto 这一行跟着缩。
 */
const bodyStyle = computed(() => ({
  'gridTemplateColumns': 'auto minmax(0, 1fr)',
  '--tree-w': `${settings.themeConfig.aiTreeWidth}px`,
}))

/**
 * 左栏（会话树）收起没有：落在 theme.json（与视频页左栏的收起同一套做法）。
 * 收起**不是卸载**：宽度与树的展开态都还在，展开回来原样。
 */
const treeCollapsed = computed(() => settings.themeConfig.aiTreeCollapsed)

function toggleTree(): void {
  void settings.setAiTreeCollapsed(!treeCollapsed.value)
}

/** 哪几个会话在跑：左栏在那些行上点一颗小圆点（几个会话可以同时在跑） */
const runningIds = computed(() =>
  [
    ...ai.runs.entries(),
  ].filter(([, run]) => run.running).map(([id]) => id),
)
</script>

<template>
  <main class="ai-view" :style="bodyStyle">
    <!-- 左栏：项目 → 会话 -->
    <aside class="ai-view__side panel" :class="{ 'is-collapsed': treeCollapsed }">
      <header class="side__head">
        <span class="side__title">会话</span>
        <!-- 起一段新的：**只是把右栏切到起始那一屏**（挑目录、写第一句都在那儿），
             不在这儿先建一个空会话 —— 这儿没有菜单，那颗「+」点下去就是那件事本身 -->
        <el-tooltip content="开一段新的（挑目录、写第一句）" placement="bottom">
          <el-button
            class="side__new"
            text
            :icon="Plus"
            aria-label="开一段新的"
            @click="ai.startNew()"
          />
        </el-tooltip>
      </header>

      <AiSessionTree
        :groups="ai.groups"
        :active-id="ai.activeId"
        :running-ids="runningIds"
        @select="ai.selectSession"
        @start="ai.startNew"
        @remove="ai.deleteSession"
      />

      <!-- 左栏底部那一行：两个不跟会话走的入口。树自己 flex:1 吃掉剩余高度，这一行永远钉在底下 -->
      <footer class="side__foot">
        <el-button class="side__skills" text :icon="MagicStick" @click="skillVisible = true">
          技能
        </el-button>
        <el-tooltip content="收起会话列表" placement="top">
          <el-button
            class="side__fold"
            text
            :icon="Fold"
            aria-label="收起会话列表"
            @click="toggleTree"
          />
        </el-tooltip>
      </footer>
    </aside>

    <!-- 两栏之间的分隔条：热区是一条通高的窄条，看得见的只有正中间那个小竖条 -->
    <PanelResizer
      v-show="!treeCollapsed"
      :width="settings.themeConfig.aiTreeWidth"
      body-class="is-resizing-ai-tree"
      @move="width => settings.setThemeWidth('aiTreeWidth', width)"
      @end="() => void settings.commitThemeWidth('aiTreeWidth')"
    />

    <section class="ai-view__main">
      <!-- 树收起来之后左栏底部那行跟着没了，这颗浮出的「展开」是唯一的开关（两屏都看得见；
           树摊开时它不画 —— 收起的开关在左栏底部那一行） -->
      <el-tooltip v-if="treeCollapsed" content="展开会话列表" placement="bottom">
        <el-button
          class="ai-view__tree-toggle"
          :icon="Expand"
          :aria-label="treeCollapsed ? '展开会话列表' : '收起会话列表'"
          @click="toggleTree"
        />
      </el-tooltip>

      <!-- 控制台：这段对话 + 底部那一栏目录与同一条 composer。
           点开回答里的文件链接时对话让位：右边并排摊开预览栏（页内分栏，不是弹层） -->
      <template v-if="ai.activeSession">
        <div class="ai-view__console">
          <section class="ai-view__log panel">
            <AiRunPanel
              :app-name="settings.settings.appName"
              :pi-version="ai.piVersion"
              :running="ai.running"
              :hydrating="ai.hydrating"
              :stopping="ai.stopping"
              :installing="ai.installing"
              :install-log="ai.installLog"
              :lines="ai.lines"
              :streaming="ai.streaming"
              :thinking-text="ai.thinkingText"
              :thinking="ai.thinkingLive"
              :confirms="ai.confirms"
              :exit-code="ai.exitCode"
              :run-error="ai.runError"
              :written="ai.written"
              @install="ai.installPi()"
              @answer="(id, allowed) => ai.answerConfirm(id, allowed)"
              @open="openPreview"
            />
          </section>

          <AiPreviewPane
            v-if="previews.length"
            :previews="previews"
            :active-key="activeKey"
            :width="previewWidth"
            @activate="activeKey = $event"
            @close="closePreview"
            @resize="previewWidth = clampPreviewWidth($event)"
          />
        </div>

        <AiLocationBar :repo-branch="repoBranch" />
        <AiComposer
          v-model:instruction="instruction"
          :images="images"
          @add-images="addImages"
          @remove-image="removeImage"
          @send="send"
          @configure="modelVisible = true"
        />
      </template>

      <!-- 起始那一屏：没挑中会话（一段都还没有 / 都删光了 / 刚点了左栏那颗「+」）——
           一句开场白压在上面，下面是同一条 composer；目录与分支是 composer 上面那一行
           （不进卡片 —— 里面是半透明的玻璃面），没选目录也画 —— 发送按钮按不动，悬停里说差什么。
           会话在发出第一句时才建（见 stores/ai.ts 的 run）。 -->
      <div v-else class="landing">
        <div class="landing__group">
          <p class="landing__hello">
            有什么想让我帮忙的吗
          </p>
          <div class="landing__box">
            <!-- 目录与分支：与挑中会话那一屏的位置栏同一个位置（composer 上面、不进它的玻璃面） -->
            <div class="landing__dir">
              <el-dropdown trigger="click" @command="onLandingDir">
                <button type="button" class="dir" :title="ai.newDir">
                  <el-icon><FolderOpened v-if="ai.newDir" /><Folder v-else /></el-icon>
                  <span class="dir__name truncate">{{ ai.newDir ? noteRootName(ai.newDir) : '选择工作目录' }}</span>
                  <el-icon class="dir__caret">
                    <ArrowDown />
                  </el-icon>
                </button>
                <template #dropdown>
                  <el-dropdown-menu>
                    <el-dropdown-item v-for="item in ai.recentDirs" :key="item" :command="item">
                      {{ noteRootName(item) }}
                    </el-dropdown-item>
                    <el-dropdown-item command="pick" :divided="ai.recentDirs.length > 0" :icon="FolderAdd">
                      选择其他目录…
                    </el-dropdown-item>
                  </el-dropdown-menu>
                </template>
              </el-dropdown>
              <span v-if="repoBranch" class="dir__branch truncate" title="这个目录当前的 git 分支">
                <el-icon><Share /></el-icon>
                {{ repoBranch }}
              </span>
            </div>

            <AiComposer
              v-model:instruction="instruction"
              :images="images"
              @add-images="addImages"
              @remove-image="removeImage"
              @send="send"
              @configure="modelVisible = true"
            />

            <!-- 只在没探到 Pi 时才有东西的一行（它随包内置，正常看不到）。控制台那一屏那颗
                 长在运行面板的顶部通知条上（见 AiRunPanel），这一屏没有那一条，所以在这儿
                 补一颗；发送那颗按钮按不动时说的就是它（见 stores/ai.ts 的 blocking） -->
            <div v-if="!ai.piVersion" class="landing__foot">
              <el-button
                size="small"
                :icon="Download"
                :loading="ai.installing"
                @click="ai.installPi()"
              >
                安装 Pi
              </el-button>
            </div>
          </div>
        </div>
      </div>
    </section>

    <!-- 弹层挂在最外层：两屏都开得出它们 -->
    <AiModelDialog v-model="modelVisible" />
    <AiSkillDialog v-model="skillVisible" />
  </main>
</template>

<style scoped>
/**
 * 左树右对话。两栏各是一张卡片（.panel 那副外壳，写在 global.css），间距与别处同源 ——
 * 左栏宽度跟着 theme.json 里的 aiTreeWidth 走（拖动分隔条改它，那颗收起按钮收它）、
 * 右栏吃掉剩余宽度，两栏各自滚。外框的留白与笔记 / 视频页同一套（左右与下边距取卡片间距，
 * 顶边归 .shell 管）。栏间留白挪到左栏的 margin-right 上，不用 grid 的 gap ——
 * 收起时留白也要跟着收到 0，gap 做不到（与视频页同一套做法）。
 * 右栏内部三行（对话 / 目录条 / composer）之间的间距在 .ai-view__main 上。
 */
.ai-view {
  position: relative;
  display: grid;
  grid-template-rows: minmax(0, 1fr);
  min-width: 0;
  min-height: 0;
  padding: 0 var(--card-gap, 10px) var(--card-gap, 10px);
}

.ai-view__side {
  display: flex;
  flex-direction: column;
  /* .panel 自带的 12px gap 对这一栏太松（用户拍板去掉）：表头与树贴着排，
     树与底部那一行的间隔由 .side__foot 自己的 margin 给 */
  gap: 0;
  /* 宽度住在 theme.json（拖两栏之间那条缝改它）；收起收到 0 —— 见 is-collapsed */
  width: var(--tree-w, 232px);
  min-height: 0;
  margin-right: var(--card-gap, 10px);
  padding: var(--sp-3);
  /**
   * 收起 / 展开的过渡（右栏左上角那颗按钮 → theme.json 的 aiTreeCollapsed，见 is-collapsed）：
   * 宽、右留白、左右内边距与边框一起动。visibility 不占时长：展开方向立即生效，
   * 收起方向由 is-collapsed 里那条带延时的声明接管。
   */
  transition:
    width 0.2s var(--ease-out),
    margin-right 0.2s var(--ease-out),
    padding-left 0.2s var(--ease-out),
    padding-right 0.2s var(--ease-out),
    border-left-width 0.2s var(--ease-out),
    border-right-width 0.2s var(--ease-out),
    opacity 0.2s var(--ease-out),
    visibility 0s;
}

/** 收起不是卸载：这一栏过渡到 0 宽、淡出，树与展开态原样留在内存里，展开回来还在 */
.ai-view__side.is-collapsed {
  width: 0;
  margin-right: 0;
  padding-left: 0;
  padding-right: 0;
  border-left-width: 0;
  border-right-width: 0;
  opacity: 0;
  /* .panel 自带 overflow: hidden，收的过程中树被裁掉，不会挤出来 */
  visibility: hidden;
  pointer-events: none;
  /* visibility 拖到动画走完再生效：淡出全程可见，收完之后里面的东西也不进 Tab 序 */
  transition:
    width 0.2s var(--ease-out),
    margin-right 0.2s var(--ease-out),
    padding-left 0.2s var(--ease-out),
    padding-right 0.2s var(--ease-out),
    border-left-width 0.2s var(--ease-out),
    border-right-width 0.2s var(--ease-out),
    opacity 0.2s var(--ease-out),
    visibility 0s 0.2s;
}

/* 拖动期间别让 0.2s 的宽度过渡跟手作对：每一帧都在改目标值，过渡只会让它拖泥带水 */
body.is-resizing-ai-tree .ai-view__side {
  transition: none;
}

/* .side__head / .side__title / .side__foot 收在 global.css（与邮箱页左栏共用） */

/* 那颗「+」与标题同高就够：它是这一栏的入口，不是页面的主操作 */
.side__new {
  width: 24px;
  height: 24px;
  padding: 0;
}

.side__skills {
  height: 24px;
  padding: 0 var(--sp-1);
  color: var(--ink-2);
  font-size: var(--fs-meta);
}

.side__fold {
  width: 24px;
  height: 24px;
  padding: 0;
  color: var(--ink-2);
}

/* 右栏：上面吃剩余高度（对话），下面两行定高（目录栏与 composer）。
   收起左栏的那颗按钮浮在它的左上角，得有定位当参照 */
.ai-view__main {
  position: relative;
  display: grid;
  grid-template-rows: minmax(0, 1fr) auto auto;
  /* 三行（对话 / 目录条 / composer）之间的缝取设置里的「卡片间距」，与列间距、外框留白同源 */
  gap: var(--card-gap, 10px);
  min-width: 0;
  min-height: 0;
}

/**
 * 树收起之后浮出的那颗「展开」：右栏（两屏都是它）的左上角 —— 那会儿左栏底部那行已经
 * 跟着整栏收到 0 宽里去了，它是唯一的开关。滚动的内容会从它底下过：默认变体自带一块
 * 实底与一圈边，压着的字不至于读不成行；比正文略抬一层，别被流式那几行的 relative 抢了点击。
 */
.ai-view__tree-toggle {
  position: absolute;
  top: var(--sp-2);
  left: var(--sp-2);
  z-index: 1;
  width: 24px;
  height: 24px;
  padding: 0;
}

/**
 * 控制台那一行：对话与预览栏并排。预览栏的宽度长在它自己身上（AiView 里钳位，
 * 拖它左缘那条缝改），一张 Tab 都没有的时候这行只剩对话 —— 占满整行。
 *
 * 两栏间距取设置里的「卡片间距」（--card-gap，App.vue 写在 .app 上），和其他页的栏间缝同一档；
 * 预览栏那条把手按这个间距落到缝线正中（见 AiPreviewPane 的 .pane__resizer）。
 */
.ai-view__console {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  gap: var(--card-gap, 10px);
  min-height: 0;
}

.ai-view__log {
  display: flex;
  flex-direction: column;
  min-height: 0;
  padding: var(--sp-3);
  overflow: hidden;
}

/* ---------- 起始那一屏 ---------- */

/**
 * 开场白 + composer 作为一组居中：`.landing__group` 的 auto 上下外边距在放得下时居中，
 * 放不下时照常从顶上排、由这一栏自己滚（不靠 `justify-content: center` 居中 ——
 * 那会把上面那半截永远推出可视区）。
 */
.landing {
  display: flex;
  flex-direction: column;
  align-items: center;
  min-height: 0;
  overflow-y: auto;
  padding: var(--sp-4) 0;
}

.landing__group {
  display: flex;
  flex-direction: column;
  gap: var(--sp-5);
  width: min(100%, 720px);
  margin: auto 0;
}

/* 那一句开场白：这一屏唯一的大字，居中；时段问候只在顶栏那一行，这里不重复 */
.landing__hello {
  margin: 0;
  color: var(--ink);
  font-size: var(--fs-display);
  font-weight: 600;
  letter-spacing: -0.02em;
  text-align: center;
}

.landing__box {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

/* 目录与分支那一行：与挑中会话那一屏的位置栏同一个位置（composer 上面、不进它的玻璃面） */
.landing__dir {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  min-width: 0;
  flex-wrap: wrap;
}

/* 目录键：与位置栏那颗同一副样子（浅底 chip） */
.dir {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  height: 28px;
  padding: 0 var(--sp-3);
  border: 0;
  border-radius: var(--r-md);
  background: var(--bg-inset);
  color: var(--ink-2);
  font-family: inherit;
  font-size: var(--fs-meta);
  cursor: pointer;
}

.dir:hover {
  background: var(--bg-selected);
}

.dir__name {
  max-width: 320px;
}

.dir__caret {
  flex-shrink: 0;
  color: var(--ink-3);
  font-size: 12px;
}

/* 后面那截分支：只是说事实，点不动；没仓库 / 没装 git 时整截不画 */
.dir__branch {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
  color: var(--ink-3);
  font-size: var(--fs-meta);
}

/* 输入框底下那一行：只在没探到 Pi 时才出现（那颗「安装 Pi」，居中） */
.landing__foot {
  display: flex;
  align-items: center;
  justify-content: center;
  gap: var(--sp-2);
  flex-wrap: wrap;
}
</style>
