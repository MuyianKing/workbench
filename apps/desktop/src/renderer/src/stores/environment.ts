import type { EnvServiceId } from '@workbench/environment'
import type { EnvService, EnvSnapshot, InstallableGlobalTool, InstallablePackageManager, NrmStatus, NvmStatus, PackageManagerStatus } from '@/types'
import { defineStore } from 'pinia'
/**
 * 本机环境：包管理器、Node 版本（nvm）、npm 镜像（nrm），以及数据目录的位置。
 *
 * 这几项的共同点是**探测出来的**而不是用户配的：它们由 Rust 侧扫目录 / 起 `--version`
 * 得到，界面只负责展示与触发刷新。安装类动作（npm 全局装包管理器 / nrm）也在这里，
 * 因为它们都要开系统终端、都要把最后一行输出顶在系统状态卡片上。
 *
 * 环境页那组（运行时快照 + MySQL / Redis 启停）也在这一份 store 里：它们同样描述本机环境，
 * 只是多了「动作态」—— 启动 / 停止期间 `envAction` 标住是哪一个服务，卡片据此画加载态。
 */
import { computed, ref } from 'vue'
import { notifyError, notifySuccess } from '@/notify'
import { startEnvironmentService, stopEnvironmentService } from '@/workbench/env'
import { useSettingsStore } from './settings'
import { SYSTEM_PM_TERMINAL, useTerminalStore } from './terminal'

export const useEnvironmentStore = defineStore('environment', () => {
  const terminal = useTerminalStore()
  const settings = useSettingsStore()

  const packageManagers = ref<PackageManagerStatus | null>(null)
  /** 正在通过 npm 全局安装的全局工具（包管理器 / nrm），null 表示空闲 */
  const pmInstalling = ref<InstallableGlobalTool | null>(null)
  /** 安装过程的最新一行 npm 输出，仅安装期间有值 */
  const pmInstallLog = ref('')
  /** nvm 探测结果：可选的项目级 Node 版本来自这里 */
  const nvm = ref<NvmStatus | null>(null)
  /** 正在切换的全局 Node 版本，null 表示空闲 */
  const nvmSwitching = ref<string | null>(null)
  /** nrm 探测结果：当前 npm 镜像与可切换的清单来自这里 */
  const nrm = ref<NrmStatus | null>(null)
  /** 正在切换的镜像名，null 表示空闲 */
  const nrmSwitching = ref<string | null>(null)
  /** 环境页快照：运行时 + 两个本地服务；null = 还没扫过 */
  const envSnapshot = ref<EnvSnapshot | null>(null)
  /** 环境页首次 / 手动重扫进行中 */
  const envScanning = ref(false)
  /** 环境页的失败原因（首次扫描失败时页面要如实说，不伪装成空环境） */
  const envError = ref('')
  /** 正在启停的服务；卡片据此画「启动中 / 停止中」并禁按钮 */
  const envAction = ref<{ id: EnvService['id'], kind: 'starting' | 'stopping' } | null>(null)
  /**
   * 固定到首页的服务 id（本机设置项 `envHomeServices`，见 types/settings.ts）。
   *
   * 环境配置页每张服务卡上的「固定到首页」走 `toggleServiceHome`；首页那张卡片只画
   * 清单里的服务 —— 停止的也在（所以能从首页一键启动），一个都没固定时给空态。
   */
  const homeServices = computed(() => settings.settings.envHomeServices)
  /**
   * 首屏那轮探测还在不在跑：三项都要起子进程 / 扫目录，几百毫秒到几秒才回来，
   * 期间「null」的意思是「还没问到」而不是「没装」—— 界面靠它把两种情况分开。
   * 初值就是 true：探测从应用一起来就开始（refreshAll 排在 loadData 之后才发出，
   * 但那几秒里「还没问到」这个事实已经成立），第一轮 refreshAll 完成后才落回 false。
   */
  const probing = ref(true)
  /**
   * 数据目录按环境固定（安装版 `%APPDATA%\Workbench\data`、开发版
   * `%APPDATA%\Workbench-dev\data`；宿主侧唯一真源）。
   * 界面只在「关于」那一屏如实显示它 —— 没有「换目录」这回事。
   */
  const dataDir = ref('')

  /** 重新探测包管理器。装上东西之后界面上那一列状态就靠它刷新 */
  async function refreshPackageManagers(): Promise<void> {
    const result = await window.workbench.checkPackageManagers()
    if (result.ok && result.data)
      packageManagers.value = result.data
    else
      console.warn('探测包管理器失败', result.error)
  }

  /** 重新探测 nrm：装完 / 换完镜像后那一行状态靠它刷新 */
  async function refreshNrm(): Promise<void> {
    const result = await window.workbench.getNrmStatus()
    if (result.ok && result.data)
      nrm.value = result.data
    else
      console.warn('读取 nrm 状态失败', result.error)
  }

  /** 重新探测 nvm（装上 / 卸载了 Node 版本后手动刷新用） */
  async function refreshNvm(): Promise<void> {
    const result = await window.workbench.getNvmStatus()
    if (result.ok && result.data)
      nvm.value = result.data
    else
      console.warn('读取 nvm 状态失败', result.error)
  }

  /** 首屏三项探测一起跑（各自要起子进程 / 扫目录，不挡首屏） */
  function refreshAll(): void {
    probing.value = true
    void Promise.allSettled([
      refreshPackageManagers(),
      refreshNvm(),
      refreshNrm(),
    ]).then(() => {
      probing.value = false
    })
  }

  /**
   * 环境页扫描。进页面时调一次；30 秒内重复进页面不重扫（每次扫描都要起五条探测线程，
   * 刚看完又点回来没必要再跑一遍），手动刷新按钮传 true。
   */
  async function scanEnv(force = false): Promise<boolean> {
    if (envScanning.value)
      return false
    if (!force && envSnapshot.value && Date.now() - envSnapshot.value.scannedAt < 30_000)
      return true

    envScanning.value = true
    try {
      const result = await window.workbench.scanEnvironment()
      if (result.ok && result.data) {
        envSnapshot.value = result.data
        envError.value = ''
        return true
      }
      envError.value = result.error ?? '检测本机环境失败'
      return false
    }
    finally {
      envScanning.value = false
    }
  }

  function serviceOf(id: string): EnvService | null {
    return envSnapshot.value?.services.find(service => service.id === id) ?? null
  }

  /** 启动一个本地服务：适配层等端口通了才回快照，期间卡片显示「启动中」 */
  async function startService(id: string): Promise<boolean> {
    if (envAction.value)
      return false
    const service = serviceOf(id)
    if (!service)
      return false

    envAction.value = { id, kind: 'starting' }
    try {
      const result = await startEnvironmentService(service)
      if (result.ok && result.data) {
        envSnapshot.value = result.data
        envError.value = ''
      }
      if (!result.ok) {
        notifyError(result.error ?? `启动 ${service.name} 失败`)
        return false
      }
      notifySuccess(`${service.name} 已启动`)
      return true
    }
    finally {
      envAction.value = null
    }
  }

  /** 停止一个本地服务：先走服务自己的 CLI，失败再按端口结束进程树；端口空出来才算成功 */
  async function stopService(id: string): Promise<boolean> {
    if (envAction.value)
      return false
    const service = serviceOf(id)
    if (!service)
      return false

    envAction.value = { id, kind: 'stopping' }
    try {
      const result = await stopEnvironmentService(service)
      if (result.ok && result.data) {
        envSnapshot.value = result.data
        envError.value = ''
      }
      if (!result.ok) {
        notifyError(result.error ?? `停止 ${service.name} 失败`)
        return false
      }
      notifySuccess(`${service.name} 已停止`)
      return true
    }
    finally {
      envAction.value = null
    }
  }

  /**
   * 把某个服务固定到首页 / 从首页取消。
   *
   * 只是个本机展示清单，与探测、启停都无关：固定的服务即使停着也留在首页卡片上，
   * 没固定的不画。落盘走设置（`envHomeServices`，不进外观同步）。
   */
  async function toggleServiceHome(id: EnvServiceId): Promise<boolean> {
    const current = settings.settings.envHomeServices
    const next = current.includes(id)
      ? current.filter(item => item !== id)
      : [...current, id]
    return settings.updateSettings({ envHomeServices: next })
  }

  /**
   * 自动探测不到时手动挑程序。选中路径交给 Rust 校验（必须是对应的 mysqld.exe /
   * redis-server.exe），存进本机缓存后直接返回重扫结果。
   */
  async function chooseServiceExecutable(id: string): Promise<boolean> {
    const service = serviceOf(id)
    if (!service)
      return false
    const path = await window.workbench.pickFile(`选择 ${service.name} 程序`, [
      {
        name: '可执行文件',
        extensions: ['exe'],
      },
    ])
    if (!path)
      return false

    const result = await window.workbench.setEnvironmentServiceExecutable(id, path)
    if (result.ok && result.data) {
      envSnapshot.value = result.data
      envError.value = ''
      notifySuccess(`已指定 ${service.name} 程序`)
      return true
    }
    notifyError(result.error ?? `指定 ${service.name} 程序失败`)
    return false
  }

  async function loadDataDir(): Promise<void> {
    const result = await window.workbench.getDataDir()
    if (result.ok && result.data)
      dataDir.value = result.data
    else
      console.warn('读取数据目录失败', result.error)
  }

  /**
   * 把配置里的版本映射到 nvm 里真实装了的版本：
   * 精确匹配优先，「20」/「20.20」这类段前缀落到该段内最高的版本（与主进程判定一致）。
   */
  function installedNodeVersion(wanted?: string): string | null {
    const target = (wanted ?? '').trim().replace(/^v/i, '')
    if (!target)
      return null

    const versions = nvm.value?.versions ?? []
    if (versions.includes(target))
      return target
    if (!/^\d+(\.\d+)*$/.test(target))
      return null
    // versions 已按版本号降序，find 命中的就是符合前缀的最高版本
    return versions.find(v => v.startsWith(`${target}.`)) ?? null
  }

  /**
   * 用 npm 全局安装一个工具（yarn / pnpm / nrm）。
   *
   * 三个包共一条通道：都要开系统终端、都要把 npm 的输出顶在系统状态卡片上，
   * 区别只在装完刷哪一项探测结果。装的事交给适配层（它知道走哪条命令），
   * 这里只负责界面上的状态与提示。
   *
   * 安装结果以「重新探测」为准而不是 npm 的退出码：npm 有时装了包仍返回非 0。
   * 失败的情况也照样刷一遍 —— 例如装成功了但 PATH 还没生效，至少状态是准的。
   */
  async function installGlobalTool(tool: InstallableGlobalTool): Promise<boolean> {
    if (pmInstalling.value)
      return false

    terminal.openSystemTerminal(`安装 ${tool}`)
    // 同一轮接一轮地装不同的包时，日志从零开始，别把上一次的输出混进来
    terminal.clearTerminalLogs(SYSTEM_PM_TERMINAL)

    const startedAt = Date.now()
    // 终端状态的写入口收在 terminal store 的这个 action 里（系统终端不走主进程的状态事件）
    terminal.setSystemTerminalStatus('installing', {
      currentCommand: `npm install -g ${tool}`,
      startedAt,
    })
    terminal.appendSystemLog(`npm install -g ${tool}`, 'cmd')

    pmInstalling.value = tool
    pmInstallLog.value = ''

    const settle = (status: 'success' | 'failed', note?: string): void => {
      terminal.setSystemTerminalStatus(status, { startedAt: undefined, durationMs: Date.now() - startedAt })
      if (note) {
        terminal.appendSystemLog(note, status === 'failed'
          ? 'err'
          : 'sys')
      }
    }

    const refresh = (): Promise<void> =>
      tool === 'nrm'
        ? refreshNrm()
        : refreshPackageManagers()

    try {
      const result
        = tool === 'nrm'
          ? await window.workbench.installNrm()
          : await window.workbench.installPackageManager(tool)
      await refresh()
      if (!result.ok) {
        settle('failed', result.error ?? `${tool} 安装失败`)
        notifyError(result.error ?? `安装 ${tool} 失败`)
        return false
      }
      settle('success', `${tool} 安装完成，已刷新环境状态`)
      notifySuccess(`${tool} 安装完成`)
      return true
    }
    catch (err) {
      await refresh()
      const message = (err as Error).message || `安装 ${tool} 失败`
      settle('failed', message)
      notifyError(message)
      return false
    }
    finally {
      pmInstalling.value = null
      pmInstallLog.value = ''
    }
  }

  function installPackageManager(pm: InstallablePackageManager): Promise<boolean> {
    return installGlobalTool(pm)
  }

  /** 一键安装 nrm；与包管理器共用一条安装通道，一次只装一个 */
  function installNrm(): Promise<boolean> {
    return installGlobalTool('nrm')
  }

  /**
   * 全局切到某个已安装的 Node 版本（重建 NVM_SYMLINK 软链，需管理员）。
   *
   * 改的是所有新进程的 Node，不只是 Workbench：成功与失败都给一句明确反馈，
   * 并把重新探测的 nvm 状态落回去；node 那一行的版本也跟着重探。
   */
  async function useNvmVersion(version: string): Promise<boolean> {
    if (nvmSwitching.value || !version)
      return false

    nvmSwitching.value = version
    try {
      const result = await window.workbench.useNvmVersion(version)
      if (!result.ok) {
        notifyError(result.error ?? `切换到 Node ${version} 失败`)
        return false
      }
      nvm.value = result.data ?? nvm.value
      // node 行取的是包管理器探测的 `node -v`，切完要重探才会跟着变
      void refreshPackageManagers()
      notifySuccess(`已切到 Node v${version}，新开终端生效`)
      return true
    }
    finally {
      nvmSwitching.value = null
    }
  }

  /**
   * 换一个 npm 镜像源（nrm use）。
   *
   * 改的是 npm 的全局配置，此后所有不带自己的 .npmrc 的项目都走新源，
   * 所以成功与失败都给一句明确反馈，并把重新探测的结果落回 nrm 那一行。
   */
  async function useNrmRegistry(name: string): Promise<boolean> {
    if (nrmSwitching.value || !name)
      return false

    nrmSwitching.value = name
    try {
      const result = await window.workbench.useNrmRegistry(name)
      if (!result.ok) {
        notifyError(result.error ?? `切换到 ${name} 失败`)
        return false
      }
      nrm.value = result.data ?? nrm.value
      notifySuccess(`npm 镜像已切到 ${name}`)
      return true
    }
    finally {
      nrmSwitching.value = null
    }
  }

  /** 安装过程的那一行 npm 输出由主进程推过来（完整过程进终端由 terminal store 订阅） */
  function installListeners(): void {
    window.workbench.onPmInstallLog((event) => {
      pmInstallLog.value = event.text
    })
  }

  return {
    packageManagers,
    pmInstalling,
    pmInstallLog,
    nvm,
    nvmSwitching,
    nrm,
    nrmSwitching,
    envSnapshot,
    envScanning,
    envError,
    envAction,
    probing,
    dataDir,
    homeServices,
    refreshPackageManagers,
    refreshNvm,
    refreshNrm,
    refreshAll,
    scanEnv,
    startService,
    stopService,
    toggleServiceHome,
    chooseServiceExecutable,
    loadDataDir,
    installedNodeVersion,
    installGlobalTool,
    installPackageManager,
    installNrm,
    useNvmVersion,
    useNrmRegistry,
    installListeners,
  }
})
