import type { AddProjectInput, CommandEntry, CustomCommand, Project, ProjectGitPull, ProjectScripts, Result, ScanResult, TerminalKind, WorkbenchApi } from '@/types'
import { customRef, fail, nextProjectColor, ok, samePath } from '@workbench/core'
import { openDialog } from './api-system'
import { errorText, guard, invoke } from './bridge'
import { emit } from './events'
import * as quick from './quick-launch'
import * as scanner from './scanner'
import * as session from './session'
import * as state from './state'

/**
 * 项目这一侧的通道：项目 CRUD、分组、快捷启动、独立命令，以及进程十件事。
 *
 * 「起什么命令由这一层决定（后端只认整行命令）」——所以项目 / 命令的查找
 * （withProject / withCommand）也必须在这一层，后端拿不到这份数据。
 */

/** 起命令要先找到对象：命令构造在这一层，后端拿不到项目/命令数据 */
function withProject(
  id: string,
  task: (project: Project) => Promise<Result<null>>,
): Promise<Result<null>> {
  const project = state.projects().find(item => item.id === id)
  return project
    ? task(project)
    : Promise.resolve(fail('找不到该项目'))
}

function withCommand(
  id: string,
  task: (entry: CommandEntry) => Promise<Result<null>>,
): Promise<Result<null>> {
  const entry = state.commandList().find(item => item.id === id)
  return entry
    ? task(entry)
    : Promise.resolve(fail('找不到该命令'))
}

/**
 * 后端项目（Java）的启动 / 打包：识别到的是整行命令，挂成自定义命令再引用。
 *
 * `scripts.serve/build` 存的是 `@custom:<i>`，执行时按原文走 `cmd /C`，
 * 不依赖 node / npm / nvm（见 session.ts 的 commandLineOf 与 stores/projects.ts 的 guardProject）。
 */
function backendScripts(scan: ScanResult): ProjectScripts {
  const custom: CustomCommand[] = []
  let serve: string | undefined
  let build: string[] = []
  let defaultBuild: string | undefined

  if (scan.serveCommand) {
    custom.push({ name: '启动', command: scan.serveCommand })
    serve = customRef(custom.length - 1)
  }
  if (scan.buildCommand) {
    custom.push({ name: '打包', command: scan.buildCommand })
    const ref = customRef(custom.length - 1)
    build = [ref]
    defaultBuild = ref
  }

  return {
    serve,
    build,
    defaultBuild,
    custom: custom.length ? custom : undefined,
  }
}

export const projectApi = {
  // ---------- 项目 ----------
  scanProject: (dirPath: string) =>
    guard(Promise.resolve(scanner.scan(dirPath)), '扫描项目失败'),

  /**
   * 新增项目：校验目录 → 扫描 package.json → 组装并落盘。
   * 组装规则照着 Electron 版 ipc.ts 的 addProject 搬过来。
   */
  addProject: async (input: AddProjectInput): Promise<Result<Project>> => {
    if (!input || typeof input.path !== 'string')
      return fail('参数不合法')

    const dirPath = input.path.trim()
    let isDir: boolean
    try {
      isDir = await invoke<boolean>('fs_is_dir', { path: dirPath })
    }
    catch (error) {
      // 「问不到」与「不是目录」是两回事：前者要把原因说出来，别当成用户选错了路径
      return fail(errorText(error, '检查目录失败'))
    }
    if (!isDir) {
      return fail('目录不存在或不是文件夹')
    }

    // 界面已经拦过一次，这里是兜底：路径写法不同（盘符大小写、斜杠方向）也算同一个目录
    const existing = state.projects().find(project => samePath(project.path, dirPath))
    if (existing)
      return fail(`该目录已经添加过了（「${existing.name}」）`)

    const scan = await scanner.scan(dirPath)

    // 没有 package.json / 解析失败都不是拒绝理由：启动打包靠用户配的命令，
    // 有没有 Node 脚本只是「自动识别到了没有」的差别。只有目录本身有问题才拒。
    if (!scan.ok && !scan.parseError && !scan.missingPackageJson)
      return fail(scan.error ?? '项目扫描失败')

    const buildList = Array.isArray(input.build)
      ? input.build
      : scan.build
    // 后端项目：识别到的是整行命令，挂成自定义命令；前端仍旧用 package.json 的脚本名
    const scripts: ProjectScripts
      = scan.projectType === 'java'
        ? backendScripts(scan)
        : {
            serve: input.serve || scan.serve,
            build: buildList,
            defaultBuild: input.defaultBuild || buildList[0],
          }

    const project: Project = {
      id: crypto.randomUUID(),
      name: input.name?.trim() || scan.name,
      path: dirPath,
      // 标识色：自动取一个当前用得最少的颜色，前五个项目因此两两不同（见 packages/core/src/project-color.ts）
      color: nextProjectColor(state.projects().map(item => item.color)),
      packageManager: 'auto',
      detectedPackageManager: scan.detectedPackageManager,
      framework: scan.framework || (scan.projectType === 'java'
        ? 'Java'
        : 'Node'),
      projectType: scan.projectType,
      description: scan.description,
      version: scan.version || '0.0.0',
      scripts,
      outputDir: scan.outputDir ?? '',
      // Java 后端把配置里声明的 server.port 记成期望端口：日志识别不到时也能打开浏览器 / 检测 / 查占用
      portOverride: scan.projectType === 'java'
        ? scan.servePort
        : undefined,
      nodeRequirement: scan.enginesNode,
      autoOpenExplorer: true,
      // 客观记下有没有 package.json，仅供「安装依赖」按钮判断；不作为项目分类展示
      hasPackageJson: scan.projectType === 'node',
      // 首页展示：只有界面明确勾了才写 true —— 缺省与老项目都是不展示（见 Project.home）
      home: input.home === true || undefined,
      groupId: input.groupId,
      order: state.projects().length,
      createdAt: Date.now(),
      lastUsedAt: Date.now(),
    }

    state.addProject(project)
    emit('projectChanged', project)
    return ok(project)
  },

  listProjects: () => Promise.resolve(ok(state.listProjects())),
  updateProject: (id: string, patch: Parameters<WorkbenchApi['updateProject']>[1]) =>
    guard(Promise.resolve(state.updateProject(id, patch)), '更新项目失败'),
  removeProject: (id: string) => {
    state.removeProject(id)
    return Promise.resolve(ok(null))
  },
  relocateProject: (id: string, newPath: string) =>
    guard(Promise.resolve(state.relocateProject(id, newPath)), '重新绑定路径失败'),
  checkProjectPaths: () => guard(state.checkProjectPaths(), '检查项目目录失败'),

  /**
   * 项目卡的 git pull：宿主侧直启 git 在项目目录里跑 `git pull --ff-only`。
   *
   * 只在用户点菜单里那一项时走 —— 项目仓库平时仍然只读；凭据用系统 git 那一套，
   * 不注入同步仓库的账号 token（见 project_git.rs 的注释）。
   */
  pullProjectGit: async (dir: string): Promise<Result<ProjectGitPull>> => {
    const result = await guard(
      invoke<{ branch?: unknown, received?: unknown }>('project_git_pull', { dir }),
      '拉取项目代码失败',
    )
    if (!result.ok || !result.data)
      return fail(result.error ?? '拉取项目代码失败')

    return ok({
      branch: typeof result.data.branch === 'string'
        ? result.data.branch
        : '',
      received: result.data.received === true,
    })
  },

  // ---------- 分组 ----------
  createGroup: (name: string) =>
    guard(Promise.resolve(state.createGroup(name)), '创建分组失败'),
  renameGroup: (id: string, name: string) =>
    guard(Promise.resolve(state.renameGroup(id, name)), '重命名分组失败'),
  removeGroup: (id: string) => {
    state.removeGroup(id)
    return Promise.resolve(ok(null))
  },
  reorderGroups: (ids: string[]) =>
    guard(Promise.resolve(state.reorderGroups(ids)), '重排分组失败'),

  // ---------- 快捷启动 ----------
  // 这几个是数组 / 对象形状的取值接口，必须真实现：落到「未移植」兜底会返回 Result 对象，
  // 而 store 会当数组遍历，直接抛错并把整条 init() 打断（系统状态探测就因此一直没跑起来）。
  listQuickApps: () => guard(state.quickAppList(), '读取快捷启动失败'),
  pickQuickTarget: () =>
    openDialog({
      directory: false,
      multiple: false,
      title: '选择要启动的程序',
      filters: [
        {
          name: '程序',
          extensions: ['exe', 'lnk', 'bat', 'cmd'],
        },
        {
          name: '全部文件',
          extensions: ['*'],
        },
      ],
    }),
  /** 启动命令的「浏览」：从项目根打开文件对话框，挑一个可执行脚本 */
  pickCommandFile: (defaultPath?: string) =>
    openDialog({
      directory: false,
      multiple: false,
      title: '选择要执行的脚本',
      defaultPath,
      filters: [
        {
          name: '脚本 / 程序',
          extensions: [
            'bat',
            'cmd',
            'ps1',
            'sh',
            'jar',
            'exe',
          ],
        },
        {
          name: '全部文件',
          extensions: ['*'],
        },
      ],
    }),
  addQuickApp: (input: Parameters<WorkbenchApi['addQuickApp']>[0]) =>
    guard(Promise.resolve(state.addQuickApp(input)), '添加快捷启动失败'),
  updateQuickApp: (id: string, patch: Parameters<WorkbenchApi['updateQuickApp']>[1]) =>
    guard(Promise.resolve(state.updateQuickApp(id, patch)), '更新快捷启动失败'),
  removeQuickApp: (id: string) => {
    state.removeQuickApp(id)
    return Promise.resolve(ok(null))
  },
  reorderQuickApps: (ids: string[]) =>
    guard(Promise.resolve(state.reorderQuickApps(ids)), '重排快捷启动失败'),

  /** 启动：走 ShellExecute，进程不归 Workbench 管 */
  launchQuickApp: (id: string) => quick.launch(id),

  /** 取程序图标（data URL）；取不到就失败，界面用首字母兜底 */
  quickAppIcon: (target: string) => quick.icon(target),

  // ---------- 独立命令 ----------
  listCommands: () => Promise.resolve(ok(state.commandList())),
  addCommand: (input: Parameters<WorkbenchApi['addCommand']>[0]) =>
    guard(Promise.resolve(state.addCommand(input)), '添加命令失败'),
  updateCommand: (id: string, patch: Parameters<WorkbenchApi['updateCommand']>[1]) =>
    guard(Promise.resolve(state.updateCommand(id, patch)), '更新命令失败'),
  removeCommand: (id: string) => {
    state.removeCommand(id)
    return Promise.resolve(ok(null))
  },

  // ---------- 进程：项目十件事 ----------
  // 起什么命令由这里决定（后端只认整行命令），所以项目查找也要在这一层做
  install: (id: string) => withProject(id, project => session.installProject(project)),
  start: (id: string) => withProject(id, project => session.startProject(project)),
  build: (id: string, script: string) =>
    withProject(id, project => session.buildProject(project, script)),
  runCustom: (id: string, index: number) =>
    withProject(id, project => session.runCustom(project, index)),
  stop: (id: string, kind?: TerminalKind) => session.stopOwner(id, kind),
  startCommand: (id: string) => withCommand(id, entry => session.startCommand(entry)),
  stopCommand: (id: string) => session.stopCommand(id),
} as Partial<WorkbenchApi>
