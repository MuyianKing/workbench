import type { ProjectSort } from '@workbench/core'
import type { ProcessTarget, TerminalKey } from './terminal'

import type { ActivityBreakdown, ActivityCounts, ActivityView, AddProjectInput, CustomCommand, PackageManager, ProcessStatusEvent, Project, ProjectGroup, ProjectPatch, ProjectType, ScanResult } from '@/types'
import { backfillProjectColors as backfillColors, customRef, customRefIndex, delay, devServerUrl, projectTypeOf, reorderById, sanitizeProjectSort } from '@workbench/core'
import { RUNNING_STATUS } from '@workbench/terminal'

import { sanitizeDeviceIds } from '@workbench/work-log'
import { defineStore } from 'pinia'
/**
 * 项目与分组：列表、筛选排序、抽屉与「添加项目」，以及项目的启停打包。
 *
 * 这个 store 曾经有 2600 行、装下十来个不相干的领域。现在按领域拆开之后，
 * 这里只剩「项目」本身，其余各归各家：
 *   - 终端 / 运行态 / 日志 → `terminal.ts`
 *   - 设置 / 外观 / 首页布局 → `settings.ts`
 *   - 当前页 / 导航 → `nav.ts`
 *   - 包管理器 / nvm / nrm / 数据目录 → `environment.ts`
 *   - 快捷启动 / 命令 → `catalog.ts`
 *   - 账号 → `auth.ts`
 *   - 每秒时钟 / 「今天 00:00」 → `composables/use-wall-clock.ts`
 *
 * 它同时是**启动编排的落点**（`init`）：各 store 的事件订阅、首屏取数与几项后台探测
 * 都在这里按顺序发起，因为它们之间的先后顺序是有讲究的（外观必须先落地）。
 */
import { computed, ref, watch } from 'vue'
import { confirmAction, notifyError, notifySuccess, notifyWarning } from '@/notify'
import { reapOrphansOnStart } from '@/workbench'
import { useAuthStore } from './auth'
import { useCatalogStore } from './catalog'
import { useEnvironmentStore } from './environment'
import { useSettingsStore } from './settings'
import { useTerminalStore } from './terminal'

/** 未分组项目在筛选栏里的伪分组 id */
export const UNGROUPED = 'ungrouped'

export const useProjectsStore = defineStore('projects', () => {
  const settingsStore = useSettingsStore()
  const terminal = useTerminalStore()
  const catalog = useCatalogStore()
  const environment = useEnvironmentStore()

  const projects = ref<Project[]>([])
  const groups = ref<ProjectGroup[]>([])
  const ready = ref(false)
  /** 项目目录是否仍然存在；尚未检查过的项目按有效处理 */
  const pathValidity = ref<Record<string, boolean>>({})
  /**
   * 正在拉取的项目。菜单点完就关，卡片上那颗「⋯」按钮据此转圈 ——
   * 一次 pull 要走网络，最长会等到宿主侧 60 秒的超时。
   */
  const pullingIds = ref<Set<string>>(new Set())
  /** 按天聚合的操作总次数，首页活跃度图的深浅用；任何一种来源记了一笔就重拉 */
  const activity = ref<ActivityCounts>({})
  /** 各来源的分项（日期 → 来源 → 次数），图里格子的悬停提示用它 */
  const activityDays = ref<ActivityBreakdown>({})

  const groupFilter = ref<string>('all')
  /**
   * 类型筛选（内存态，不落盘）：和分组筛选一样是临时的镜片，不是「记住的偏好」。
   * `all` 不按类型筛；老数据用 `projectTypeOf` 兜底推断。
   */
  const typeFilter = ref<'all' | ProjectType>('all')

  /**
   * 排序方式（行为记忆）：初值来自设置，之后跟着设置走。
   *
   * 设置是异步载入的、数据目录还可能被整份换掉，所以这里要核一遍 ——
   * 与 nav store 的 activeView 是同一条路。它**不是**「这台机器长什么样」的配置，
   * 所以住在数据文件里、不进 theme.json（见 apps/desktop/src/renderer/src/types.ts 的那一段）。
   */
  const sortBy = ref<ProjectSort>(sanitizeProjectSort(settingsStore.settings.projectSort))

  watch(
    () => settingsStore.settings.projectSort,
    (value) => {
      sortBy.value = sanitizeProjectSort(value)
    },
    { immediate: true },
  )

  /** 筛选/排序状态只经 action 变更，模板里不再直接赋值，非法值也无从写进来 */
  function setGroupFilter(value: string): void {
    groupFilter.value = value
  }

  function setTypeFilter(value: 'all' | ProjectType): void {
    typeFilter.value = value
  }

  /**
   * 换排序方式：就地生效并落盘（下次打开还停在这一档）。
   *
   * 与切页写 activeView 同一条路 —— 顺序会立刻重排，写入在后台跑，
   * 失败由 updateSettings 统一提示。相同值直接返回：不值得为一次没变化的点击写一次文件。
   */
  function setSortBy(value: ProjectSort): void {
    if (value === sortBy.value)
      return
    sortBy.value = value
    void settingsStore.updateSettings({ projectSort: value })
  }

  const drawerProjectId = ref<string | null>(null)
  const addDialogVisible = ref(false)

  function openAddDialog(): void {
    addDialogVisible.value = true
  }

  function closeAddDialog(): void {
    addDialogVisible.value = false
  }

  // ---------- 初始化 ----------

  let initialized = false

  async function init(): Promise<void> {
    if (initialized)
      return
    initialized = true

    await loadData()
    installListeners()

    // 系统状态卡片要的这几项探测不挡首屏：它们各自要起子进程（npm / yarn / pnpm --version）
    // 与扫一遍 nvm 目录，加起来几百毫秒到几秒，而首屏只关心项目列表。让它们自己跑，
    // 回来再填进卡片就行 —— 挡在这里纯属白等。
    environment.refreshAll()
    ready.value = true
    snapshotProjects()
    // 老数据文件里的项目还没有标识色，补齐（顺序有讲究，见函数注释）
    backfillProjectColors()

    void refreshPaths()
    // 先处理残留、再按端口认运行状态：这两件事并行时，探测可能先看到残留进程还在监听，
    // 随后清理把它杀掉，状态就再也没人收回来 —— 更新重启后卡片一直挂着「运行中」。
    // 开发服务的残留不杀，由后面的端口探测接管（规则见 @workbench/core 的 orphan）。
    void (async () => {
      await reapOrphansOnStart()
      // 项目可能在上次关闭后、或在 Workbench 之外已经跑起来了，进应用先按端口认一遍
      void detectAll()
      // 命令卡片同理：它连日志都可能没有（在外面启动的），只能靠端口认
      void catalog.detectAllCommands()
    })()
    // 账号状态只读凭据管理器，很快；顶栏的头像要靠它才会在首帧之后补上
    void useAuthStore().refreshAuth()
    // 目录与程序都可能在应用之外被移动/删除，窗口重新获得焦点时复查一次
    window.addEventListener('focus', () => {
      void refreshPaths()
      void catalog.refreshQuickApps()
      // 「外部运行中」是探测出来的快照：用户可能在应用之外把服务停了。回来时复认一遍，
      // 免得卡片一直挂着「运行中」（更新后接管的那类也靠它保持准确）。Workbench 自己的
      // 会话不重探 —— 它们有退出事件，状态本来就准。
      void detectAll()
      void catalog.detectAllCommands()
    })
  }

  let panelInitialized = false

  /**
   * 快捷面板窗口（独立渲染层）首次初始化：只做取数与事件订阅。
   *
   * 与 `init` 的差别是**不跑残留清理 / 不刷新账号**：那些动作会改数据文件（走 RPC 回到主窗口执行），
   * 主窗口启动时已经做过一次，面板窗口只需要把当前数据铺进自己的 store 用来画卡片。
   */
  async function initPanel(): Promise<void> {
    if (panelInitialized)
      return
    panelInitialized = true

    await loadData()
    installListeners({ background: false })
    environment.refreshAll()
    ready.value = true
    snapshotProjects()
    backfillProjectColors()
    void refreshPaths()
    void detectAll()
    void catalog.detectAllCommands()
  }

  /** 快捷面板每次重新呼出前刷新一遍数据（取数 + 端口重认；不重复清残留） */
  async function refreshPanel(): Promise<void> {
    await loadData()
    await refreshActivity()
    environment.refreshAll()
    void refreshPaths()
    void detectAll()
    void catalog.detectAllCommands()
  }

  /**
   * 各 store 自己关心的事件各自订阅，这里只挂两条跨领域的。
   * `background: false` 给独立快捷面板窗口用：递归的活跃度轮询在主窗口那份跑了，面板只需听广播。
   */
  function installListeners(options: { background?: boolean } = {}): void {
    terminal.installListeners()
    settingsStore.installListeners()
    catalog.installListeners()
    environment.installListeners()

    // 主进程更新了项目（执行记录、最近使用时间），同步回本地列表
    window.workbench.onProjectChanged(onProjectChanged)
    // 端口的自动维护跟着会话状态走（写回 / 清空，见 onProjectStatus）
    window.workbench.onStatus(onProjectStatus)
    // 活跃度记了一笔（任何一种来源，见 workbench/activity.ts）：重新拉一次计数。
    // 与 onProjectChanged 分开挂：改项目名 / 改分组也会推 projectChanged，那些不改活跃度，
    // 顺手重拉一次纯属白跑（原先就是这么绑的，拆开之后各走各的）
    window.workbench.onActivityChanged(() => void refreshActivity())
    // 别人的机器推上来的账本要有人来问才读得到（一小时的同步也在取数时顺带触发，
    // 见 workbench/activity.ts）。这张图不一定有人动它，所以每分钟问一次 ——
    // 合并只在内存里，不到同步点不联网
    if (options.background !== false)
      window.setInterval(() => void refreshActivity(), 60_000)
  }

  /** 拉一次项目 / 分组 / 设置 / 数据目录 */
  async function loadData(): Promise<void> {
    const listed = await window.workbench.listProjects()
    if (!listed.ok || !listed.data) {
      notifyError(listed.error ?? '读取项目列表失败')
      return
    }
    const data = listed.data
    projects.value = data.projects
    groups.value = data.groups
    for (const project of data.projects) terminal.runtimeOf(project.id)

    // 外观先落地。主题与首页布局决定界面长什么样，必须排在一串与外观无关的调用前面 ——
    // 排到后面的话，用户会先看见默认外观、几十到几百毫秒后才被换成自己的设置。
    // 首屏快照是启动那一瞬的值，所以这里仍照当前值核一遍。
    await settingsStore.loadAppearance()

    // 其余与外观无关，并行拉完即可。
    const [, view] = await Promise.all([
      environment.loadDataDir(),
      window.workbench.getActivity(),
      catalog.refreshQuickApps(),
      catalog.refreshCommands(),
    ])
    if (view.ok && view.data)
      applyActivity(view.data)
    for (const item of catalog.commands) terminal.runtimeOf(item.id)
  }

  /** 把一份活跃度快照铺进两个 ref：总数画图、分项写格子的悬停提示 */
  function applyActivity(view: ActivityView): void {
    activity.value = view.total
    activityDays.value = view.days
  }

  /** 重新拉一次活跃度（任何一种来源记了一笔之后调用，见 installListeners） */
  async function refreshActivity(): Promise<void> {
    const result = await window.workbench.getActivity()
    if (result.ok && result.data)
      applyActivity(result.data)
  }

  /** 主进程更新了项目（执行记录、最近使用时间），同步回本地列表 */
  function onProjectChanged(updated: Project): void {
    const index = projects.value.findIndex(p => p.id === updated.id)
    if (index === -1)
      return

    // 先更新落盘快照，避免这次同步又被 watcher 推回主进程
    pushedSnapshot.set(updated.id, JSON.stringify(editableOf(updated)))
    projects.value[index] = updated
  }

  // ---------- 项目与分组 ----------

  function findProject(id: string): Project | undefined {
    return projects.value.find(p => p.id === id)
  }

  /** 同一分组内是否已有同名项目（规则：允许重复，但要给提示） */
  function hasDuplicateName(
    name: string,
    groupId: string | undefined,
    excludeId?: string,
  ): boolean {
    const target = name.trim().toLowerCase()
    if (!target)
      return false
    return projects.value.some(
      p =>
        p.id !== excludeId
        && p.name.trim().toLowerCase() === target
        && (p.groupId ?? undefined) === (groupId ?? undefined),
    )
  }

  /** 改完显示名后调用，重复时只提示不阻断 */
  function warnIfDuplicateName(project: Project): void {
    if (hasDuplicateName(project.name, project.groupId, project.id)) {
      notifyWarning('同一分组下已有同名项目，建议改用更易区分的显示名')
    }
  }

  /** 拖拽 / 下拉改分组：真正的落盘交给 projects 的深度 watch */
  function assignGroup(id: string, groupId: string | undefined): void {
    const project = findProject(id)
    if (!project)
      return
    if ((project.groupId ?? undefined) === (groupId ?? undefined))
      return

    project.groupId = groupId
    notifySuccess(groupId
      ? `已移入「${groupName(groupId)}」`
      : '已移出分组')
  }

  /**
   * 切换「在首页展示」（项目卡「⋯」菜单与详情抽屉共用）。
   *
   * 就地改后同样交给深度 watch 落盘；给一句提示是因为**在首页那张卡上关掉它，卡片会立刻消失**，
   * 没有这句话就成了「点了它自己没了」。写成 false 也会被 editableOf 收成「字段不存在」。
   */
  function setHome(id: string, value: boolean): void {
    const project = findProject(id)
    if (!project)
      return
    if ((project.home === true) === value)
      return

    project.home = value
    notifySuccess(value
      ? `「${project.name}」已放到首页`
      : `「${project.name}」已从首页移除`)
  }

  async function addProject(input: AddProjectInput): Promise<boolean> {
    // IPC 走结构化克隆，reactive 代理无法被克隆，跨进程前先转成普通对象
    const payload: AddProjectInput = {
      path: input.path,
      name: input.name,
      groupId: input.groupId,
      serve: input.serve,
      build: [...input.build],
      defaultBuild: input.defaultBuild,
      // 漏掉它勾了「在首页展示」也会静默失效
      home: input.home === true,
    }

    const result = await window.workbench.addProject(payload)
    if (!result.ok || !result.data) {
      notifyError(result.error ?? '添加项目失败')
      return false
    }
    projects.value.push(result.data)
    terminal.runtimeOf(result.data.id)
    pathValidity.value[result.data.id] = true
    notifySuccess(`已添加 ${result.data.name}`)
    warnIfDuplicateName(result.data)
    return true
  }

  /**
   * 把一次重新扫描的结果用回已有项目。
   *
   * 开抽屉时顺手升级存量项目：更新类型 / 框架 / 描述；若是 Java 后端且当前启动、打包、
   * 自定义命令都还空着，就把识别到的命令挂上。**只填空，不覆盖**用户已配的命令 ——
   * 用户改过的命令不会因为打开一次抽屉被冲掉。
   */
  function applyScan(id: string, scan: ScanResult): void {
    const project = findProject(id)
    if (!project)
      return

    project.projectType = scan.projectType
    if (scan.framework)
      project.framework = scan.framework
    if (scan.description !== undefined)
      project.description = scan.description

    if (scan.projectType !== 'java')
      return
    // 配置里声明了端口（Spring Boot 的 server.port）且用户还没手填过，就记成期望端口
    if (scan.servePort && !project.portOverride)
      project.portOverride = scan.servePort
    // 已经有任何启动 / 打包 / 自定义命令就保持不动
    if (project.scripts.serve || project.scripts.build.length || project.scripts.custom?.length)
      return
    if (!scan.serveCommand && !scan.buildCommand)
      return

    const custom: CustomCommand[] = []
    if (scan.serveCommand) {
      custom.push({ name: '启动', command: scan.serveCommand })
      project.scripts.serve = customRef(custom.length - 1)
    }
    if (scan.buildCommand) {
      custom.push({ name: '打包', command: scan.buildCommand })
      const ref = customRef(custom.length - 1)
      project.scripts.build = [ref]
      project.scripts.defaultBuild = ref
    }
    project.scripts.custom = custom
    if (scan.outputDir && !project.outputDir)
      project.outputDir = scan.outputDir
  }

  /**
   * 移除项目。确认框在这里而不是调用方：项目卡与详情抽屉两个入口共用同一句话，
   * 各写一遍迟早会分叉（原先就是两份逐字重复的确认框）。
   */
  async function removeProject(id: string): Promise<void> {
    const project = findProject(id)
    const agreed = await confirmAction(
      `确定把「${project?.name ?? '该项目'}」从列表中移除？磁盘上的项目文件不会被删除。`,
      '移除项目',
      { confirmButtonText: '移除' },
    )
    if (!agreed)
      return

    const result = await window.workbench.removeProject(id)
    if (!result.ok) {
      notifyError(result.error ?? '移除失败')
      return
    }
    const index = projects.value.findIndex(p => p.id === id)
    if (index !== -1)
      projects.value.splice(index, 1)
    terminal.forgetRuntime(id)
    delete pathValidity.value[id]
    terminal.dropTerminalsOf(id)
    if (drawerProjectId.value === id)
      drawerProjectId.value = null
    notifySuccess('已从列表移除')
  }

  /** 按 order 排好的分组；筛选栏、抽屉下拉、管理弹窗都用这一份 */
  const sortedGroups = computed(() =>
    [...groups.value].sort((a, b) => (a.order ?? 0) - (b.order ?? 0)),
  )

  /** 拖动排序：先本地生效再落盘，失败则整份回滚 */
  async function reorderGroups(ids: string[]): Promise<void> {
    const snapshot = groups.value.slice()
    groups.value = reorderById(groups.value, ids).map((group, index) => ({
      ...group,
      order: index,
    }))

    const result = await window.workbench.reorderGroups(ids)
    if (!result.ok || !result.data) {
      groups.value = snapshot
      notifyError(result.error ?? '保存分组顺序失败')
      return
    }
    groups.value = result.data
  }

  /** 创建分组，成功时返回新分组，便于调用方直接选中 */
  async function createGroup(name: string): Promise<ProjectGroup | null> {
    const result = await window.workbench.createGroup(name)
    if (!result.ok || !result.data) {
      notifyError(result.error ?? '创建分组失败')
      return null
    }
    groups.value.push(result.data)
    return result.data
  }

  /** 重命名分组，成功返回 true */
  async function renameGroup(id: string, name: string): Promise<boolean> {
    const result = await window.workbench.renameGroup(id, name)
    if (!result.ok || !result.data) {
      notifyError(result.error ?? '重命名分组失败')
      return false
    }
    const index = groups.value.findIndex(g => g.id === id)
    if (index !== -1)
      groups.value[index] = result.data
    return true
  }

  async function removeGroup(id: string): Promise<void> {
    const result = await window.workbench.removeGroup(id)
    if (!result.ok) {
      notifyError(result.error ?? '删除分组失败')
      return
    }
    groups.value = groups.value.filter(g => g.id !== id)
    for (const project of projects.value) {
      if (project.groupId === id)
        project.groupId = undefined
    }
    if (groupFilter.value === id)
      groupFilter.value = 'all'
  }

  // ---------- 配置变更自动落盘 ----------

  /** 同 addProject：patch 会经 IPC 传输，必须转成普通对象 */
  function editableOf(project: Project): ProjectPatch {
    return {
      name: project.name,
      packageManager: project.packageManager,
      // 重新识别会更新这三项；不放进投影的话，升级结果只留在内存里、重启就回退
      projectType: project.projectType,
      framework: project.framework,
      description: project.description,
      scripts: {
        serve: project.scripts.serve,
        build: [...project.scripts.build],
        defaultBuild: project.scripts.defaultBuild,
        custom: project.scripts.custom?.map(item => ({
          name: item.name,
          command: item.command,
        })),
      },
      outputDir: project.outputDir ?? '',
      autoOpenExplorer: project.autoOpenExplorer,
      // 未选择时送空串而不是 undefined：结构化克隆后键仍在，主进程才能识别「清空」
      nodeVersion: project.nodeVersion ?? '',
      port: project.port ?? null,
      // 手动配置的端口：null = 清空（与 port 同一条落盘口径）
      portOverride: project.portOverride ?? null,
      groupId: project.groupId,
      // 归属设备：收敛成去重后的非空 id 列表；空数组也带上，主进程才能识别「清空」
      deviceIds: sanitizeDeviceIds(project.deviceIds),
      color: project.color,
      // 同上，落盘口径统一成「不展示 = 没有这个字段」，界面写成 false 也在这里收掉
      home: project.home === true || undefined,
    }
  }

  /**
   * 给还没有标识色的项目补一个（老数据文件里没有这个字段）。
   *
   * **必须排在 snapshotProjects() 之后调用**：补出来的颜色要靠下面那条「配置变更自动落盘」的
   * watch 推给后端，而它只推「与快照不同」的项目 —— 顺序反过来的话，快照里记的已经是补好的值，
   * 这批颜色就永远写不进磁盘了（下次启动又补一遍，界面上看不出问题，但一直白补）。
   *
   * 是就地改 `projects.value`：这条路径本来就是这个 store 改项目的写法（见 editableOf 上面那段）。
   */
  function backfillProjectColors(): void {
    const patch = backfillColors(projects.value)
    for (const project of projects.value) {
      const color = patch[project.id]
      if (color)
        project.color = color
    }
  }

  /**
   * 参与落盘的字段投影。
   *
   * 原先这里是 `watch(projects, ..., { deep: true })`：主进程推回来的 `history` / `lastUsedAt`
   * 这类运行期字段也会触发，然后对**全部项目**各跑一次 `editableOf + JSON.stringify`。
   * 改成盯这份投影之后，只有真正会落盘的字段变了才进重算，深遍历那一步也省了。
   */
  const editableProjects = computed(() =>
    projects.value.map(project => ({
      id: project.id,
      patch: editableOf(project),
    })),
  )

  const pushedSnapshot = new Map<string, string>()

  function snapshotProjects(): void {
    pushedSnapshot.clear()
    for (const item of editableProjects.value)
      pushedSnapshot.set(item.id, JSON.stringify(item.patch))
  }

  let pushTimer: number | null = null

  /** 把当前待写的配置立刻推出去（抽屉关闭时调用，不等 400ms 防抖） */
  function flushPendingWrites(): void {
    if (pushTimer) {
      window.clearTimeout(pushTimer)
      pushTimer = null
    }
    for (const item of editableProjects.value) {
      const next = JSON.stringify(item.patch)
      if (pushedSnapshot.get(item.id) === next)
        continue
      pushedSnapshot.set(item.id, next)
      void window.workbench.updateProject(item.id, item.patch)
    }
  }

  watch(editableProjects, () => {
    if (!ready.value)
      return
    if (pushTimer)
      window.clearTimeout(pushTimer)
    pushTimer = window.setTimeout(() => {
      pushTimer = null
      flushPendingWrites()
    }, 400)
  })

  // ---------- 操作 ----------

  /**
   * 命令执行前的守卫。
   *
   * commandOnly 表示这条命令是用户配的原文（自定义命令 / 选作启动打包的自定义引用），
   * 不依赖 Node 生态，因此不查 nvm 版本与包管理器是否安装；查了反而会误拦 cargo 这类命令。
   * 走 npm 脚本与「安装依赖」的用默认守卫，照旧检查 Node 环境。
   */
  async function guardProject(
    id: string,
    options: { commandOnly?: boolean } = {},
  ): Promise<Project | null> {
    const project = findProject(id)
    if (!project)
      return null

    if (!isPathValid(id)) {
      notifyError('项目目录不存在，请先重新定位')
      return null
    }

    if (options.commandOnly)
      return project

    // 选了 nvm 版本就必须真的装了，否则命令会悄悄跑在系统 node 上
    const wantedNode = project.nodeVersion?.trim()
    if (wantedNode && environment.nvm && !environment.installedNodeVersion(wantedNode)) {
      notifyError(`未在 nvm 中找到 Node v${wantedNode}，请在项目详情「环境」里重新选择`)
      return null
    }

    const pm = resolvedPm(project)
    if (environment.packageManagers && !environment.packageManagers[pm]) {
      notifyError(`未检测到 ${pm}，请先安装并确保它在系统 PATH 中`)
      return null
    }
    return project
  }

  /**
   * 一个项目在「检测 / 停止」眼里的样子。
   *
   * 与命令的差别只有这四句文案 —— 检测与停止的实现是同一份（见 terminal store 的
   * detectTarget / stopTarget），拆开之前两边是两段各 45 行的镜像代码。
   */
  function targetOf(project: Project, lane: TerminalKey = 'start'): ProcessTarget {
    return {
      id: project.id,
      name: project.name,
      subject: '项目',
      lane,
      noPortHint: '这个项目还没有记下监听端口：启动一次后会自动识别，之后才能检测',
      busyHint: '项目正在执行 Workbench 启动的命令，无需检测',
    }
  }

  async function install(id: string): Promise<void> {
    const project = await guardProject(id)
    if (!project)
      return
    // 安装依赖是针对 Node 项目的动作：目录里没有 package.json 时没有可装的东西
    if (project.hasPackageJson === false) {
      notifyWarning('这个目录没有 package.json，无需安装依赖')
      return
    }
    terminal.focusTerminal(id, 'install')
    const result = await window.workbench.install(id)
    if (!result.ok)
      notifyError(result.error ?? '安装依赖失败')
  }

  // ---------- 端口：自动识别为主，手动配置兜底 ----------

  /** 生效端口：手动配置优先，其次自动识别到的那个 */
  function portOf(project: Project): number | undefined {
    return project.portOverride ?? project.port
  }

  /** 改自动端口只走这里：上面那条「配置变更自动落盘」的 watch 会把它写进数据文件 */
  function setProjectPort(id: string, port: number | undefined): void {
    const project = findProject(id)
    if (!project || project.port === port)
      return
    project.port = port
  }

  /**
   * 自动识别到的端口由应用自己维护；用户手动填的那个走 `Project.portOverride`，两边互不覆盖。
   *
   * 只认「启动」那条会话：日志里认出监听端口就写回 `port`，那条会话结束（停止 / 自己退出 /
   * 启动失败）就清空。应用直接关掉时走不到这里，端口会留到下次启动 ——
   * detectAll 靠它认出「在 Workbench 之外还跑着」的服务（见 docs/modules/projects.md）。
   */
  function onProjectStatus(event: ProcessStatusEvent): void {
    if (terminal.terminalOf(event.terminal)?.kind !== 'start')
      return

    // 先记住端口：成功退出后下面会清掉自动端口，复核时还要用它。
    // 复核优先用自动识别到的实际端口，其次才是手动配置的期望端口。
    const project = findProject(event.projectId)
    const expected = project
      ? (project.port ?? project.portOverride)
      : undefined

    if (event.port !== undefined) {
      setProjectPort(event.projectId, event.port)
      return
    }

    if (!RUNNING_STATUS.includes(event.status))
      setProjectPort(event.projectId, undefined)

    // 启动命令自己退出了：按端口复核这次启动到底成没成（包装脚本可能起完服务就退出）
    if (event.status === 'success' && expected)
      void verifyStartResult(event.projectId, expected)
  }

  /** 启动退出复核的轮询节奏：约 15 秒内端口一直空闲才判失败（Spring Boot 冷启动可能要 10 秒以上） */
  const START_VERIFY_ATTEMPTS = 16
  const START_VERIFY_INTERVAL_MS = 1000

  /**
   * 启动命令正常退出后的复核。
   *
   * 很多启动命令是个包装脚本（RuoYi 的 `ry.bat` 会用 `start javaw` 起服务后自己退出），
   * 退出码 0 既不代表服务起来了、也不代表没起来。这里按「生效端口」再探几次：
   * 端口在监听就接管成「运行中（外部）」；一直空闲就落成「启动失败」。
   * 探测本身失败（未知）时不改判 —— 那可能只是服务还没起来。
   *
   * 复核期间用户又点了启动 / 停止时直接退出，不覆盖新的状态。
   */
  async function verifyStartResult(id: string, port: number): Promise<void> {
    const project = findProject(id)
    if (!project)
      return

    for (let attempt = 0; attempt < START_VERIFY_ATTEMPTS; attempt++) {
      if (attempt > 0)
        await delay(START_VERIFY_INTERVAL_MS)

      const rt = terminal.laneRuntimeOf(id, 'start')
      if (rt.status !== 'success')
        return

      const result = await terminal.detectTarget({
        ...targetOf(project),
        port,
      }, { silent: true })
      if (result.running) {
        // detectTarget 已接管成「外部运行中」；把实际端口记回项目，下次启动的探测还能接着用它
        setProjectPort(id, port)
        return
      }
      if (!result.known)
        return // 探测失败，端口状态未知，保持原样
    }

    const rt = terminal.laneRuntimeOf(id, 'start')
    if (rt.status !== 'success')
      return

    terminal.failStart(id)
    notifyError(`启动命令已退出，端口 ${port} 一直没有被监听，判定启动失败`)
  }

  async function start(id: string): Promise<void> {
    // 启动命令若是自定义引用（原始命令行），走不依赖 Node 生态的守卫
    const configured = findProject(id)
    const isCustom = configured
      ? customRefIndex(configured.scripts.serve) !== null
      : false
    const project = await guardProject(id, { commandOnly: isCustom })
    if (!project)
      return

    // Node 版本不满足只提示不阻断（F-9.3）；自定义命令没有 nodeRequirement，这条会直接 ok
    if (!isCustom) {
      const node = await window.workbench.checkNodeVersion(id)
      if (node.ok && node.data && !node.data.ok) {
        notifyWarning(`项目要求 Node ${node.data.required}，当前为 ${node.data.actual}，启动可能失败`)
      }
    }

    // 先看手动配置 / 上一次记下的端口，其次用本次会话里从启动日志识别到的那个。
    // 都没有就静默跳过 —— 不知道端口就无从检测占用。
    const rt = terminal.laneRuntimeOf(id, 'start')
    if (!(await terminal.ensurePortFree(id, 'start', portOf(project) ?? rt.port)))
      return

    terminal.focusTerminal(id, 'start')
    const result = await window.workbench.start(id)
    if (!result.ok)
      notifyError(result.error ?? '启动失败')
  }

  async function build(id: string, script?: string): Promise<void> {
    const configured = findProject(id)
    const target = script ?? configured?.scripts.defaultBuild ?? configured?.scripts.build[0]
    // 打包命令若是自定义引用，走不依赖 Node 生态的守卫
    const isCustom = customRefIndex(target) !== null
    const project = await guardProject(id, { commandOnly: isCustom })
    if (!project)
      return

    if (!target) {
      notifyWarning('未配置打包命令，请在项目详情中选择')
      return
    }

    terminal.focusTerminal(id, 'build')
    const result = await window.workbench.build(id, target)
    if (!result.ok)
      notifyError(result.error ?? '打包失败')
  }

  /**
   * 停止项目上的某一类操作（启动 / 打包 / 安装 / 某条自定义命令）。
   *
   * 卡片与抽屉上每颗按钮只停自己那一类：dev server 还在跑时按「停止打包」不会误杀它，
   * 反过来也一样。外部启动的那种按端口结束，先确认一次（实现见 terminal store）。
   */
  async function stop(id: string, lane: TerminalKey = 'start'): Promise<boolean> {
    const project = findProject(id)
    if (!project)
      return false

    // 停在应用之外启动的那种：端口线索随结束一起清掉（Workbench 自己的会话由 onProjectStatus 清）
    const rt = terminal.laneRuntimeOf(id, lane)
    const external = rt.external === true
    const stopped = await terminal.stopTarget(
      targetOf(project, lane),
      () => window.workbench.stop(id, terminal.laneKind(lane)),
    )
    if (stopped && external)
      setProjectPort(id, undefined)
    return stopped
  }

  /** 检测项目是否已经在运行（判据是端口占用，实现见 terminal store） */
  async function detect(id: string, options: { silent?: boolean } = {}): Promise<boolean> {
    const project = findProject(id)
    if (!project)
      return false

    const port = portOf(project)
    const result = await terminal.detectTarget({
      ...targetOf(project),
      port,
    }, options)
    // 只有确认端口空闲才清掉自动记着的端口 —— 探测失败（超时 / 通道出错）时端口状态是未知的，
    // 清了下次启动的残留清理会把还在跑的 dev server 当残留杀掉（见 terminal.detectTarget / orphan）。
    // 手动配置的 portOverride 不清：那是用户的期望值，不是自动识别的结果。
    if (result.known && !result.running && project.port !== undefined) {
      // 记下「哪次把哪个端口判成空闲并清掉」：Rust 侧把 connect 超时映射成 inUse=false，
      // 这种假空闲在日志里和真空闲长得一样，只有在这里留痕才能在下次「项目被关」时倒查。
      void window.workbench.logError(
        `[端口探测] 项目「${project.name}」端口 ${port} 判为空闲，已清空端口记录（下次启动将不再按此端口保留残留进程）`,
      )
      setProjectPort(id, undefined)
    }
    return result.running
  }

  /** 启动应用后做一次全量检测：项目可能是在 Workbench 之外启动、至今还跑着的 */
  async function detectAll(): Promise<void> {
    const targets = projects.value.filter(project => portOf(project))
    await Promise.all(targets.map(project => detect(project.id, { silent: true })))
  }

  /** 执行项目配置里的第 index 条自定义命令（F-2.6） */
  async function runCustom(id: string, index: number): Promise<void> {
    // 自定义命令是用户配的整行原文，不依赖 Node 生态
    const project = await guardProject(id, { commandOnly: true })
    if (!project)
      return

    const command = project.scripts.custom?.[index]
    if (!command) {
      notifyWarning('该自定义命令已不存在')
      return
    }

    terminal.focusTerminal(id, `custom:${index}`)
    const result = await window.workbench.runCustom(id, index)
    if (!result.ok)
      notifyError(result.error ?? `执行「${command.name}」失败`)
  }

  /** 重启：停止并等进程真正退出后再启动，不再靠固定延时赌时序 */
  async function restart(id: string): Promise<void> {
    const rt = terminal.laneRuntimeOf(id, 'start')
    if (RUNNING_STATUS.includes(rt.status)) {
      if (rt.external) {
        // 外部进程没有退出事件可等，结束成功与否看 stop 的返回值
        if (!(await stop(id, 'start')))
          return
      }
      else {
        await window.workbench.stop(id, 'start')
        if (!(await terminal.waitForIdle(id, 'start'))) {
          notifyError('停止超时，请稍后再试')
          return
        }
      }
    }
    await start(id)
  }

  async function reveal(targetPath: string): Promise<void> {
    const result = await window.workbench.reveal(targetPath)
    if (!result.ok)
      notifyError(result.error ?? '打开目录失败')
  }

  async function openInVSCode(targetPath: string): Promise<void> {
    const result = await window.workbench.openInVSCode(targetPath)
    if (!result.ok)
      notifyError(result.error ?? '打开 VS Code 失败')
  }

  /** 这个项目是否正在跑 git pull（卡片上的更多按钮据此转圈、菜单项禁用） */
  function isPulling(id: string): boolean {
    return pullingIds.value.has(id)
  }

  /**
   * 项目卡的 git pull：用户显式点菜单里那一项才在项目目录里跑一次
   * `git pull --ff-only`。不弹确认 —— 只快进；分叉 / 有未提交改动时 git 自己会拒绝，
   * 不会替用户合并或开 rebase。
   */
  async function pullProject(id: string): Promise<void> {
    const project = findProject(id)
    if (!project || isPulling(id))
      return

    pullingIds.value.add(id)
    try {
      const result = await window.workbench.pullProjectGit(project.path)
      if (!result.ok) {
        notifyError(result.error ?? '拉取项目代码失败')
        return
      }

      const branch = result.data?.branch
      if (result.data?.received) {
        notifySuccess(branch
          ? `已拉取 ${branch} 的最新代码`
          : '已拉取最新代码')
      }
      else {
        notifySuccess('已经是最新版本')
      }
    }
    finally {
      pullingIds.value.delete(id)
    }
  }

  /**
   * 把开发服务交给系统默认浏览器打开（用户点卡片上那颗分享图标才走这里，
   * 不会因为「项目跑起来了」自己弹窗 —— 见 docs/modules/projects.md）。
   *
   * 端口与卡片上显示的那个同源：先取运行态里认出来的实际端口，没有才退入手动配置 / 上次运行记下的。
   * 都没有时什么也不做 —— 入口本来就不该画出来。
   */
  async function openInBrowser(id: string): Promise<void> {
    const project = findProject(id)
    const port = terminal.laneRuntimeOf(id, 'start').port ?? (project
      ? portOf(project)
      : undefined)
    if (!port)
      return
    const result = await window.workbench.openExternal(devServerUrl(port))
    if (!result.ok)
      notifyError(result.error ?? '打开浏览器失败')
  }

  // ---------- 路径有效性 ----------

  /** 未检查过的项目按有效处理，避免首帧误禁用 */
  function isPathValid(id: string): boolean {
    return pathValidity.value[id] !== false
  }

  async function refreshPaths(): Promise<void> {
    if (!projects.value.length) {
      pathValidity.value = {}
      return
    }
    try {
      const result = await window.workbench.checkProjectPaths()
      if (result.ok && result.data)
        pathValidity.value = result.data
      else
        console.warn('检查项目路径失败', result.error)
    }
    catch (error) {
      // 兜底：通道已收敛成 Result，正常不会 reject；保持旧的有效性
      console.warn('检查项目路径失败', error)
    }
  }

  /** 目录被移动或删除后重新选择位置，并重新识别命令/包管理器 */
  async function relocate(id: string): Promise<void> {
    const project = findProject(id)
    if (!project)
      return

    const picked = await window.workbench.pickDirectory()
    if (!picked)
      return

    const result = await window.workbench.relocateProject(id, picked)
    if (!result.ok || !result.data) {
      notifyError(result.error ?? '重新定位失败')
      return
    }

    const index = projects.value.findIndex(p => p.id === id)
    if (index !== -1) {
      // 同 onProjectChanged：先登记快照，避免这次替换被 watch 当成用户编辑推回主进程
      pushedSnapshot.set(id, JSON.stringify(editableOf(result.data)))
      projects.value[index] = result.data
    }
    pathValidity.value[id] = true
    notifySuccess(`已重新定位到 ${result.data.path}`)
  }

  function openDrawer(id: string): void {
    drawerProjectId.value = id
  }

  function closeDrawer(): void {
    // 抽屉里的命令 / 配置改动走 400ms 防抖落盘；关抽屉时立刻冲一次，
    // 免得用户配完马上点卡片按钮，卡片读到的还是没落盘的旧 scripts。
    flushPendingWrites()
    drawerProjectId.value = null
  }

  // ---------- 派生数据 ----------

  function resolvedPm(project: Project): PackageManager {
    return project.packageManager === 'auto'
      ? project.detectedPackageManager
      : project.packageManager
  }

  function groupName(groupId?: string): string {
    if (!groupId)
      return '未分组'
    return groups.value.find(g => g.id === groupId)?.name ?? '未分组'
  }

  /** 「运行中」筛选标签上的计数：只数项目，不含独立命令（那是命令卡片的事） */
  const runningCount = computed(
    () => projects.value.filter(p => terminal.runtimes[p.id]?.status === 'running').length,
  )

  /** 分组 + 类型两个维度一起筛：类型是另一枚镜片，与分组筛选同时生效 */
  function matchesFilter(project: Project): boolean {
    if (typeFilter.value !== 'all' && projectTypeOf(project) !== typeFilter.value)
      return false

    if (groupFilter.value === 'all')
      return true
    if (groupFilter.value === 'running')
      return terminal.runtimes[project.id]?.status === 'running'
    if (groupFilter.value === UNGROUPED)
      return !project.groupId
    return project.groupId === groupFilter.value
  }

  /**
   * 展示顺序的快照键：项目集合 + 排序方式。
   *
   * 故意不含 lastUsedAt —— 否则点一下「启动」，那张卡片立刻跳到第一位，看着像列表被改动了。
   * 只有切换排序方式、增删项目、或重启应用时，才按最新的最近使用时间重排。
   */
  const orderKey = computed(() => `${sortBy.value}|${projects.value.map(p => p.id).join(',')}`)

  const displayOrder = ref<string[]>([])

  watch(
    orderKey,
    () => {
      const list = projects.value.slice()
      if (sortBy.value === 'recent') {
        list.sort((a, b) => (b.lastUsedAt ?? 0) - (a.lastUsedAt ?? 0))
      }
      else if (sortBy.value === 'name') {
        list.sort((a, b) => a.name.localeCompare(b.name))
      }
      else {
        list.sort((a, b) => a.createdAt - b.createdAt)
      }
      displayOrder.value = list.map(p => p.id)
    },
    // sync：避免筛选条件变化后出现一帧旧顺序
    { immediate: true, flush: 'sync' },
  )

  /** 按展示顺序排好的全部项目（不筛）；筛选列表从它出发 */
  const orderedProjects = computed(() => {
    const byId = new Map(projects.value.map(p => [p.id, p]))
    const list: Project[] = []
    for (const id of displayOrder.value) {
      const project = byId.get(id)
      if (project)
        list.push(project)
    }
    return list
  })

  /** 顺序取快照，筛选仍然实时生效（运行状态、分组都是即时反映的） */
  const filteredProjects = computed(() => orderedProjects.value.filter(matchesFilter))

  /**
   * 首页「我的项目」那张卡排的项目：勾了「在首页展示」的那些。
   *
   * 顺序就是项目页的展示顺序（`orderedProjects`），不是最近使用时间 —— 这是一份**挑出来的**
   * 名单，用户按什么顺序摆的项目页，首页就照着来；按时间排的话每启动一次卡片就会跳位置。
   */
  const homeProjects = computed(() => orderedProjects.value.filter(p => p.home === true))

  const drawerProject = computed(() =>
    drawerProjectId.value
      ? findProject(drawerProjectId.value) ?? null
      : null,
  )

  return {
    projects,
    groups,
    sortedGroups,
    ready,
    activity,
    activityDays,
    groupFilter,
    typeFilter,
    sortBy,
    setGroupFilter,
    setTypeFilter,
    setSortBy,
    filteredProjects,
    orderedProjects,
    homeProjects,
    runningCount,
    drawerProjectId,
    drawerProject,
    addDialogVisible,
    openAddDialog,
    closeAddDialog,
    init,
    initPanel,
    refreshPanel,
    findProject,
    addProject,
    applyScan,
    removeProject,
    assignGroup,
    setHome,
    reorderGroups,
    createGroup,
    renameGroup,
    removeGroup,
    warnIfDuplicateName,
    install,
    start,
    build,
    stop,
    restart,
    detect,
    runCustom,
    reveal,
    openInVSCode,
    pullProject,
    isPulling,
    openInBrowser,
    isPathValid,
    refreshPaths,
    relocate,
    openDrawer,
    closeDrawer,
    resolvedPm,
    groupName,
    refreshActivity,
  }
})
