<script setup lang="ts">
import type { InputInstance } from 'element-plus'
import type { RemoteDevice, RemoteHostFileEvent, RemoteState } from '@/types'
import { Connection, CopyDocument, Hide, Key, Monitor, Refresh, View } from '@element-plus/icons-vue'
import { ElMessage } from 'element-plus'
import { computed, onActivated, onMounted, onUnmounted, ref } from 'vue'
import AppDialog from '@/components/AppDialog.vue'

/**
 * 远程协助页：本机设备 ID / 验证码 / 允许被控开关 + 连接别人的设备。
 *
 * 会话与信令都在 Rust 侧（`remote.rs` + `crates/ppdesk-*`），这里只读写通道；
 * 控制端画面走独立的 viewer 窗口（`remote-viewer.html`），由后台打开。
 */

interface HostTransfer {
  connId: string
  id: string
  name: string
  size: number
  sent: number
  direction: 'in' | 'out'
  state: RemoteHostFileEvent['state']
  path: string
  error: string
}

const VERIFY_OPTIONS = [
  { label: '临时验证码', value: 'temp' },
  { label: '固定密码', value: 'fixed' },
  { label: '两者都用', value: 'both' },
]

const state = ref<RemoteState | null>(null)
const devices = ref<RemoteDevice[]>([])
const loadError = ref('')
const loading = ref(true)
const connectInput = ref('')
const connectError = ref('')
let unlistenState: (() => void) | null = null
let unlistenToast: (() => void) | null = null
let unlistenHostFiles: (() => void) | null = null
const hostTransfers = ref<HostTransfer[]>([])
const hostDialogOpen = ref(false)
const hostPicking = ref('')

const formattedId = computed(() => formatId(state.value?.deviceId ?? ''))
const idParts = computed(() => (state.value?.deviceId
  ? formattedId.value.split(' ')
  : []))
const online = computed(() => state.value?.online === true)
const allowRemote = computed({
  get: () => state.value?.allowRemote === true,
  set: (v: boolean) => {
    void setAllow(v)
  },
})
const verifyMode = computed({
  get: () => state.value?.verifyMode ?? 'temp',
  set: (v: string) => {
    void setMode(v)
  },
})
const tempCode = computed(() => state.value?.tempCode ?? '')
const codeVisible = ref(true)
const password = ref('')
const passwordBusy = ref(false)
const passwordTyped = computed(() => password.value.trim().length > 0)
const hasFixedPassword = computed(() => state.value?.hasFixedPassword === true)
const pwBtnLabel = computed(() => {
  if (passwordTyped.value)
    return '保存'
  return hasFixedPassword.value ? '清除' : '保存'
})
const pwBtnDisabled = computed(() => !passwordTyped.value && !hasFixedPassword.value)
const pwHint = computed(() =>
  hasFixedPassword.value ? '已设置固定密码，对方可直接用它连接' : '尚未设置固定密码')
const connectDigits = computed(() => connectInput.value.replace(/\D/g, ''))
const canConnect = computed(() => connectDigits.value.length === 9)
const activeSessions = computed(() => state.value?.activeSessions ?? [])
const hostSessions = computed(() => activeSessions.value.filter(s => s.role === 'host'))
const hostActiveCount = computed(() =>
  hostTransfers.value.filter(t => t.state === 'queued' || t.state === 'sending' || t.state === 'waiting').length)
const locked = computed(() => (state.value?.hostLockedUntil ?? 0) > Date.now())

const serverUrl = computed(() => state.value?.serverUrl || '—')
const serverDialogOpen = ref(false)
const serverDraft = ref('')
const serverSaving = ref(false)
const serverInputRef = ref<InputInstance | null>(null)
const serverProblem = computed(() => {
  const v = serverDraft.value.trim()
  if (!v)
    return '请输入服务器地址'
  if (!/^wss?:\/\/\S+$/i.test(v))
    return '服务器地址需以 ws:// 或 wss:// 开头'
  return ''
})

function formatId(digits: string): string {
  const d = digits.replace(/\D/g, '')
  if (d.length !== 9)
    return digits
  return `${d.slice(0, 3)} ${d.slice(3, 6)} ${d.slice(6, 9)}`
}

function formatWhen(ms: number): string {
  if (!ms)
    return '从未连接'
  const date = new Date(ms)
  const pad = (v: number): string => String(v).padStart(2, '0')
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`
}

async function load(): Promise<void> {
  loadError.value = ''
  const result = await window.workbench.getRemoteState()
  if (result.ok && result.data)
    state.value = result.data
  else
    loadError.value = result.error ?? '读取远程协助状态失败'
  loading.value = false
}

async function loadDevices(): Promise<void> {
  const result = await window.workbench.getRemoteDevices()
  if (result.ok && result.data)
    devices.value = result.data
}

async function setAllow(allow: boolean): Promise<void> {
  const result = await window.workbench.setRemoteAllow(allow)
  if (!result.ok)
    ElMessage.error(result.error ?? '设置失败')
  await load()
}

async function setMode(mode: string): Promise<void> {
  const result = await window.workbench.setRemoteVerifyMode(mode)
  if (!result.ok)
    ElMessage.error(result.error ?? '设置失败')
  await load()
}

async function refreshCode(): Promise<void> {
  const result = await window.workbench.refreshRemoteTempCode()
  if (!result.ok)
    ElMessage.error(result.error ?? '刷新失败')
}

async function copyShare(): Promise<void> {
  if (!state.value?.deviceId)
    return
  const text = `我的 Workbench 远程协助设备 ID：${formattedId.value}，验证码：${tempCode.value}`
  const result = await window.workbench.copyRemoteText(text)
  if (result.ok)
    ElMessage.success('已复制设备 ID 和验证码')
  else
    ElMessage.error(result.error ?? '复制失败')
}

async function savePassword(): Promise<void> {
  passwordBusy.value = true
  try {
    const result = await window.workbench.setRemoteFixedPassword(password.value.trim())
    if (result.ok) {
      ElMessage.success(password.value.trim()
        ? '固定密码已保存'
        : '固定密码已清除')
      password.value = ''
    }
    else {
      ElMessage.error(result.error ?? '保存失败')
    }
  }
  finally {
    passwordBusy.value = false
  }
}

function onConnectInput(value: string): void {
  const digits = value.replace(/\D/g, '').slice(0, 9)
  connectInput.value = formatId(digits)
  connectError.value = ''
}

async function connectTo(target?: string): Promise<void> {
  const raw = (target ?? connectInput.value).replace(/\D/g, '')
  if (raw.length !== 9) {
    connectError.value = '请输入 9 位设备 ID'
    return
  }
  if (raw === state.value?.deviceId) {
    connectError.value = '不能远程控制本机'
    return
  }
  connectError.value = ''
  const result = await window.workbench.connectRemote(raw)
  if (!result.ok)
    ElMessage.error(result.error ?? '发起连接失败')
}

function onDeviceClick(device: RemoteDevice): void {
  connectInput.value = formatId(device.id)
  connectError.value = ''
  void connectTo(device.id)
}

function openServerDialog(): void {
  serverDraft.value = state.value?.serverUrl ?? ''
  serverDialogOpen.value = true
}

function focusServerInput(): void {
  serverInputRef.value?.focus()
  serverInputRef.value?.select()
}

async function saveServer(): Promise<void> {
  if (serverProblem.value || serverSaving.value)
    return
  serverSaving.value = true
  try {
    const result = await window.workbench.setRemoteSettings({
      serverUrl: serverDraft.value.trim(),
    })
    if (!result.ok) {
      ElMessage.error(result.error ?? '保存服务器地址失败')
      return
    }
    ElMessage.success('服务器地址已保存')
    serverDialogOpen.value = false
    await load()
  }
  finally {
    serverSaving.value = false
  }
}

function formatBytes(n: number): string {
  if (!Number.isFinite(n) || n <= 0)
    return '0 B'
  if (n < 1024)
    return `${n} B`
  if (n < 1024 * 1024)
    return `${(n / 1024).toFixed(1)} KB`
  if (n < 1024 * 1024 * 1024)
    return `${(n / 1024 / 1024).toFixed(1)} MB`
  return `${(n / 1024 / 1024 / 1024).toFixed(2)} GB`
}

function hostPercent(tf: HostTransfer): number {
  if (tf.state === 'done' || tf.state === 'waiting')
    return 100
  return tf.size > 0
    ? Math.min(100, Math.floor((tf.sent / tf.size) * 100))
    : 0
}

function hostStatus(tf: HostTransfer): string {
  switch (tf.state) {
    case 'queued':
      return tf.direction === 'in'
        ? '等待接收…'
        : '等待发送…'
    case 'sending':
      return `${tf.direction === 'in'
        ? '接收中'
        : '发送中'} ${hostPercent(tf)}%（${formatBytes(tf.sent)} / ${formatBytes(tf.size)}）`
    case 'waiting':
      return '等待对方保存…'
    case 'done':
      return tf.direction === 'in'
        ? `已保存到本机：${tf.path}`
        : '已发送到对方'
    case 'failed':
      return `失败：${tf.error || '未知错误'}`
    case 'cancelled':
      return '已取消'
    default:
      return ''
  }
}

function applyHostFile(ev: RemoteHostFileEvent): void {
  const idx = hostTransfers.value.findIndex(item => item.id === ev.id)
  if (idx >= 0) {
    hostTransfers.value[idx] = { ...ev }
    return
  }
  hostTransfers.value.push({ ...ev })
  if (ev.direction === 'in' || ev.state === 'queued')
    hostDialogOpen.value = true
}

async function pickHostFiles(connId: string): Promise<void> {
  if (hostPicking.value)
    return
  hostPicking.value = connId
  try {
    const result = await window.workbench.pickFilesForRemoteHost(connId)
    if (!result.ok) {
      ElMessage.error(result.error ?? '选择文件失败')
      return
    }
    const picked = result.data ?? []
    if (!picked.length)
      return
    for (const f of picked) {
      if (hostTransfers.value.some(item => item.id === f.id))
        continue
      hostTransfers.value.push({
        connId,
        id: f.id,
        name: f.name,
        size: f.size,
        sent: 0,
        direction: 'out',
        state: 'queued',
        path: '',
        error: '',
      })
    }
    hostDialogOpen.value = true
  }
  finally {
    hostPicking.value = ''
  }
}

async function cancelHostFile(tf: HostTransfer): Promise<void> {
  const result = await window.workbench.cancelRemoteHostFile(tf.connId, tf.id)
  if (!result.ok)
    ElMessage.error(result.error ?? '取消传输失败')
}

function removeHostFile(tf: HostTransfer): void {
  hostTransfers.value = hostTransfers.value.filter(item => item.id !== tf.id)
}

function revealHostFile(tf: HostTransfer): void {
  if (tf.direction === 'in' && tf.path)
    void window.workbench.reveal(tf.path)
}

/** mounted 与 activated 挨着各来一次，用闸只放一个（与网关 / ETF 同一模式） */
let entering = false
async function enter(): Promise<void> {
  if (entering)
    return
  entering = true
  try {
    await load()
    await loadDevices()
  }
  finally {
    entering = false
  }
}

onMounted(() => {
  unlistenState = window.workbench.onRemoteState((next) => {
    state.value = next
  })
  unlistenToast = window.workbench.onRemoteToast(({ text }) => {
    ElMessage.info(text)
  })
  unlistenHostFiles = window.workbench.onRemoteHostFiles((ev) => {
    applyHostFile(ev)
  })
  void enter()
})

onActivated(() => {
  void enter()
})

onUnmounted(() => {
  unlistenState?.()
  unlistenToast?.()
  unlistenHostFiles?.()
})
</script>

<template>
  <main class="remote-view page">
    <header class="page-head">
      <div class="page-head__title">
        <h1>远程协助</h1>
      </div>
      <div class="page-head__side">
        <el-tooltip placement="bottom-end" effect="light" :show-after="80">
          <template #content>
            <div class="server-tip">
              <span class="server-tip__label">服务器地址</span>
              <span class="server-tip__url mono">{{ serverUrl }}</span>
              <span v-if="state?.serverInsecure" class="server-tip__warn">未加密连接</span>
              <span class="server-tip__hint">点击修改地址</span>
            </div>
          </template>
          <button
            type="button"
            class="status-pill"
            :class="online ? 'is-online' : 'is-offline'"
            @click="openServerDialog"
          >
            <i class="dot" />
            {{ online ? '已连接服务器' : '连接服务器中…' }}
          </button>
        </el-tooltip>
      </div>
    </header>

    <p v-if="loadError" class="note">
      {{ loadError }}
    </p>

    <p v-if="activeSessions.length" class="active-banner">
      <i class="dot" />
      <span>
        当前有 {{ activeSessions.length }} 个远程会话进行中：{{
          activeSessions.map(s => `${s.role === 'host' ? '对方控制本机' : '正在控制'} ${formatId(s.peerId)}`).join('、')
        }}
      </span>
      <span v-if="hostSessions.length" class="active-banner__actions">
        <el-button
          v-for="s in hostSessions"
          :key="s.connId"
          size="small"
          :loading="hostPicking === s.connId"
          :title="`发送文件给正在控制本机的 ${formatId(s.peerId)}`"
          @click="pickHostFiles(s.connId)"
        >
          发送文件
        </el-button>
        <el-button
          v-if="hostTransfers.length"
          size="small"
          @click="hostDialogOpen = true"
        >
          文件传输{{ hostActiveCount ? `（${hostActiveCount}）` : '' }}
        </el-button>
      </span>
      <span class="active-banner__trail">WebRTC 点对点</span>
    </p>

    <div class="remote-grid">
      <section class="panel group-panel">
        <div class="section">
          <header class="panel__head">
            <h3><el-icon><Monitor /></el-icon>本设备</h3>
            <el-switch
              v-model="allowRemote"
              :disabled="loading"
            />
          </header>

          <div class="local-body" :class="{ 'is-off': !allowRemote }">
            <div class="id-block">
              <span class="micro-label">本设备 ID</span>
              <div class="id-row">
                <div v-if="idParts.length" class="id-digits mono" aria-label="本设备 ID">
                  <span v-for="(part, index) in idParts" :key="index">{{ part }}</span>
                </div>
                <div v-else class="id-digits id-digits__pending">
                  {{ online ? '分配中…' : '连接服务器中…' }}
                </div>
                <el-button
                  class="id-share"
                  type="primary"
                  :icon="CopyDocument"
                  :disabled="!state?.deviceId"
                  @click="copyShare"
                >
                  复制并分享
                </el-button>
              </div>
            </div>

            <p v-if="locked" class="warn">
              验证失败次数过多，已暂停接受连接 10 分钟
            </p>
          </div>
        </div>

        <div class="section">
          <header class="panel__head">
            <h3><el-icon><Key /></el-icon>验证方式</h3>
          </header>

          <div class="verify-body">
            <el-segmented
              v-model="verifyMode"
              class="verify-tabs"
              :options="VERIFY_OPTIONS"
              size="small"
              aria-label="验证方式"
            />

            <div class="cred-grid">
              <div v-if="verifyMode !== 'fixed'" class="cred-tile">
                <span class="micro-label">临时验证码</span>
                <div class="cred-value-row">
                  <b class="cred-code mono">{{ codeVisible ? (tempCode || '—') : '•••• ••••' }}</b>
                  <el-button
                    class="code-action"
                    text
                    circle
                    size="small"
                    :icon="codeVisible ? View : Hide"
                    :aria-label="codeVisible ? '隐藏验证码' : '显示验证码'"
                    :title="codeVisible ? '隐藏验证码' : '显示验证码'"
                    @click="codeVisible = !codeVisible"
                  />
                  <el-button
                    class="code-action"
                    text
                    circle
                    size="small"
                    :icon="Refresh"
                    aria-label="刷新验证码"
                    title="刷新验证码"
                    @click="refreshCode"
                  />
                </div>
                <span class="cred-hint">对方输入后即可发起连接</span>
              </div>

              <div v-if="verifyMode !== 'temp'" class="cred-tile">
                <span class="micro-label">固定密码</span>
                <div class="pw-row">
                  <el-input
                    v-model="password"
                    class="pw-input"
                    type="password"
                    show-password
                    :placeholder="hasFixedPassword ? '已设置（输入新密码可替换）' : '6-32 位字母数字和英文符号'"
                    aria-label="固定密码"
                  />
                  <el-button
                    :loading="passwordBusy"
                    :disabled="pwBtnDisabled"
                    @click="savePassword"
                  >
                    {{ pwBtnLabel }}
                  </el-button>
                </div>
                <span class="cred-hint">{{ pwHint }}</span>
              </div>
            </div>
          </div>
        </div>
      </section>

      <section class="panel group-panel">
        <div class="section">
          <header class="panel__head">
            <h3><el-icon><Connection /></el-icon>连接远程设备</h3>
          </header>

          <div class="connect-field">
            <span class="micro-label">对方的 9 位设备 ID</span>
            <div class="connect-row">
              <el-input
                :model-value="connectInput"
                class="connect-input"
                placeholder="000 000 000"
                maxlength="11"
                aria-label="对方的 9 位设备 ID"
                @update:model-value="onConnectInput"
                @keyup.enter="connectTo()"
              />
              <el-button type="primary" :disabled="!canConnect" @click="connectTo()">
                连接
              </el-button>
            </div>
            <p v-if="connectError" class="field-error" role="alert">
              {{ connectError }}
            </p>
          </div>
        </div>

        <div class="section">
          <header class="panel__head">
            <h3><el-icon><Monitor /></el-icon>最近连接</h3>
            <span class="recent-count">{{ devices.length }} 台</span>
          </header>

          <p v-if="devices.length === 0" class="recent-empty">
            还没有连接记录
          </p>
          <div v-else class="device-list">
            <button
              v-for="device in devices"
              :key="device.id"
              type="button"
              class="device-row"
              @click="onDeviceClick(device)"
            >
              <span class="device-avatar">
                <el-icon><Monitor /></el-icon>
              </span>
              <span class="device-main">
                <span class="device-line1">
                  <span class="device-name truncate">{{ device.remark || device.name || '未命名设备' }}</span>
                  <i
                    class="dot"
                    :class="device.online === true ? 'is-online' : (device.online === false ? 'is-offline' : 'is-unknown')"
                  />
                  <span v-if="device.savedPassword" class="tag">已保存密码</span>
                </span>
                <span class="device-line2">
                  <span class="mono">{{ formatId(device.id) }}</span>
                  · {{ device.platform || '未知系统' }} · {{ formatWhen(device.lastConnectedAt) }}
                </span>
              </span>
            </button>
          </div>
        </div>
      </section>
    </div>

    <AppDialog
      v-model="hostDialogOpen"
      title="文件传输"
      width="540"
    >
      <div v-if="!hostTransfers.length" class="host-files-empty">
        暂无文件传输
      </div>
      <div v-else class="host-files">
        <div v-for="tf in hostTransfers" :key="tf.id" class="host-file" :class="tf.state">
          <div class="host-file__row">
            <span class="host-file__dir" :class="tf.direction">{{ tf.direction === 'in' ? '传入' : '传出' }}</span>
            <span class="host-file__name" :title="tf.name">{{ tf.name }}</span>
            <span class="host-file__size">{{ formatBytes(tf.size) }}</span>
            <el-button
              v-if="tf.direction === 'out' && (tf.state === 'queued' || tf.state === 'sending' || tf.state === 'waiting')"
              link
              type="danger"
              size="small"
              @click="cancelHostFile(tf)"
            >
              取消
            </el-button>
            <el-button
              v-if="tf.direction === 'in' && tf.state === 'done' && tf.path"
              link
              type="primary"
              size="small"
              @click="revealHostFile(tf)"
            >
              打开目录
            </el-button>
            <el-button
              v-if="tf.state === 'done' || tf.state === 'failed' || tf.state === 'cancelled'"
              link
              size="small"
              @click="removeHostFile(tf)"
            >
              移除
            </el-button>
          </div>
          <div class="host-file__bar">
            <span :style="{ width: `${hostPercent(tf)}%` }" />
          </div>
          <div class="host-file__status" :title="hostStatus(tf)">
            {{ hostStatus(tf) }}
          </div>
        </div>
      </div>
      <template #footer>
        <el-button @click="hostDialogOpen = false">
          关闭
        </el-button>
      </template>
    </AppDialog>

    <AppDialog
      v-model="serverDialogOpen"
      title="服务器地址"
      width="440"
      align-center
      penetrable
      @opened="focusServerInput"
    >
      <el-form class="form" label-position="top" @submit.prevent="saveServer">
        <el-form-item label="信令服务器地址">
          <el-input
            ref="serverInputRef"
            v-model="serverDraft"
            placeholder="wss://desk.prompt2app.dev"
            @keyup.enter="saveServer"
          />
          <p class="field__hint" :class="{ 'is-invalid': !!serverProblem }">
            {{ serverProblem || '需以 ws:// 或 wss:// 开头，修改后会自动重连' }}
          </p>
        </el-form-item>
      </el-form>

      <template #footer>
        <el-button @click="serverDialogOpen = false">
          取消
        </el-button>
        <el-button type="primary" :loading="serverSaving" :disabled="!!serverProblem" @click="saveServer">
          保存
        </el-button>
      </template>
    </AppDialog>
  </main>
</template>

<style scoped>
.remote-view {
  gap: 13px;
  padding: 12px 8px 16px;
  overflow: auto;
}

.remote-view::-webkit-scrollbar { width: 10px; height: 10px; }

.page-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 2px 2px 0;
}

.page-head h1 {
  margin: 0;
  color: var(--ink);
  font-size: 21px;
  font-weight: 650;
  letter-spacing: -0.015em;
  line-height: 1.2;
}

/* ---- 服务器状态（右上角：悬停出地址、点击改地址） ---- */

.status-pill {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  height: 28px;
  padding: 0 12px;
  border: 1px solid var(--glass-border-color);
  border-radius: 999px;
  background: rgba(var(--bg-surface-rgb), var(--card-alpha, 1));
  color: var(--ink-2);
  font-family: inherit;
  font-size: 12px;
  letter-spacing: 0.01em;
  white-space: nowrap;
  cursor: pointer;
  transition: background 0.15s ease, border-color 0.15s ease, color 0.15s ease;
}

.status-pill:hover {
  border-color: var(--glass-border-color-hover);
  color: var(--ink);
}

.server-tip {
  display: flex;
  flex-direction: column;
  gap: 2px;
  text-align: left;
}

.server-tip__label {
  color: var(--ink-3);
  font-size: 12px;
  letter-spacing: 0.02em;
}

.server-tip__url {
  color: var(--ink);
  font-size: 12px;
  word-break: break-all;
}

.server-tip__warn {
  color: var(--st-fail);
  font-size: 12px;
}

.server-tip__hint {
  margin-top: 4px;
  color: var(--ink-3);
  font-size: 12px;
}

.dot {
  width: 6px;
  height: 6px;
  flex: none;
  border-radius: 50%;
  background: var(--st-idle);
}

.dot.is-online { background: var(--st-ok); }
.dot.is-offline { background: var(--st-fail); }
.dot.is-unknown { background: var(--st-idle); }

.note,
.warn {
  margin: 0;
  padding: 8px 12px;
  border: 1px solid var(--glass-border-color);
  border-radius: var(--r-md);
  background: rgba(var(--bg-surface-rgb), var(--card-alpha, 1));
  color: var(--ink-2);
  font-size: 12px;
}

.warn { color: var(--st-fail); }

/* ---- 进行中的会话 ---- */

.active-banner {
  display: flex;
  align-items: center;
  gap: 9px;
  margin: 0;
  padding: 9px 14px;
  border: 1px solid color-mix(in srgb, var(--st-ok) 32%, transparent);
  border-radius: var(--r-lg);
  background: rgba(var(--bg-surface-rgb), var(--card-alpha, 1));
  color: var(--ink);
  font-size: 12.5px;
  font-weight: 550;
  letter-spacing: 0.01em;
}

.active-banner .dot {
  background: var(--st-ok);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--st-ok) 16%, transparent);
}

.active-banner__trail {
  margin-left: auto;
  color: var(--ink-3);
  font-size: 12px;
  font-weight: 400;
  white-space: nowrap;
}

.active-banner__actions {
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}

.host-files {
  display: flex;
  flex-direction: column;
  gap: 10px;
  max-height: 50vh;
  overflow: auto;
}

.host-files-empty {
  padding: 26px 0;
  color: var(--ink-3);
  font-size: 13px;
  text-align: center;
}

.host-file {
  padding: 8px 10px;
  border: 1px solid var(--border);
  border-radius: var(--r-md);
  background: rgba(var(--bg-surface-rgb), 0.5);
}

.host-file__row {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.host-file__dir {
  flex: none;
  padding: 1px 6px;
  border-radius: 4px;
  background: color-mix(in srgb, var(--el-color-primary) 12%, transparent);
  color: var(--el-color-primary);
  font-size: 11px;
  line-height: 1.4;
}

.host-file__dir.in {
  background: color-mix(in srgb, var(--st-ok) 14%, transparent);
  color: var(--st-ok);
}

.host-file__name {
  flex: 1 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-weight: 550;
}

.host-file__size {
  flex: none;
  color: var(--ink-3);
  font-size: 12px;
}

.host-file__bar {
  height: 4px;
  margin: 8px 0 4px;
  border-radius: 2px;
  background: var(--border);
  overflow: hidden;
}

.host-file__bar span {
  display: block;
  height: 100%;
  background: var(--el-color-primary);
  transition: width 0.15s;
}

.host-file.done .host-file__bar span {
  background: var(--st-ok);
}

.host-file.failed .host-file__bar span {
  background: var(--st-fail);
}

.host-file__status {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  color: var(--ink-3);
  font-size: 12px;
  user-select: text;
}

.host-file.failed .host-file__status {
  color: var(--st-fail);
}

/* ---- 小卡片栅格 ---- */

.remote-grid {
  display: grid;
  grid-template-columns: repeat(2, minmax(0, 500px));
  justify-content: start;
  gap: var(--card-gap, 12px);
  align-items: start;
}

.panel {
  gap: 12px;
  padding: var(--sp-3) var(--sp-4);
}

.group-panel { gap: 12px; }

.section {
  display: flex;
  flex-direction: column;
  gap: 10px;
  min-width: 0;
}

.section + .section {
  padding-top: 12px;
  border-top: 1px solid var(--glass-border-color);
}

.panel__head h3 {
  color: var(--ink);
  font-size: 13px;
  font-weight: 600;
  letter-spacing: 0.01em;
}

/* ---- 本设备：ID 主视觉 ---- */

.local-body {
  display: flex;
  flex-direction: column;
  gap: 10px;
  transition: opacity 0.18s ease;
}

.local-body.is-off { opacity: 0.48; }

.id-block {
  display: flex;
  flex-direction: column;
  gap: 2px;
  min-width: 0;
}

.micro-label {
  display: block;
  color: var(--ink-3);
  font-size: 12px;
  letter-spacing: 0.02em;
}

.id-row {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 8px 10px;
  min-width: 0;
}

.id-digits {
  display: flex;
  align-items: baseline;
  gap: 8px;
  color: var(--ink);
  font-size: 30px;
  font-weight: 600;
  letter-spacing: 0.03em;
  line-height: 1.2;
  white-space: nowrap;
}

.id-digits span { position: relative; }

.id-digits span + span::before {
  content: "";
  position: absolute;
  left: -6px;
  top: 50%;
  width: 3px;
  height: 3px;
  margin-top: -2px;
  border-radius: 50%;
  background: var(--ink-3);
}

.id-digits__pending {
  color: var(--ink-2);
  font-family: var(--font-ui);
  font-size: 15px;
  font-weight: 550;
  letter-spacing: 0;
}

.id-share {
  flex: none;
  margin-left: auto;
}

/* ---- 验证方式 ---- */

.verify-body {
  display: flex;
  flex-direction: column;
  gap: 10px;
}

.verify-tabs.el-segmented {
  flex: 0 0 auto;
  align-self: flex-start;
  font-size: 12px;
}

.verify-tabs :deep(.el-segmented__item) {
  padding: 1px 8px;
}

.cred-grid {
  display: flex;
  flex-direction: column;
  gap: 8px;
  min-width: 0;
}

.cred-tile {
  display: flex;
  flex-direction: column;
  gap: 4px;
  min-width: 0;
  padding: 8px 10px 9px;
  border: 1px solid var(--glass-border-color);
  border-radius: var(--r-md);
  background: rgba(var(--bg-surface-rgb), 0.5);
}

.cred-value-row {
  display: flex;
  align-items: center;
  gap: 2px;
  min-width: 0;
}

.cred-code {
  flex: 1;
  min-width: 0;
  color: var(--ink);
  font-size: 18px;
  font-weight: 600;
  letter-spacing: 0.07em;
  line-height: 1.5;
  white-space: nowrap;
}

.cred-value-row :deep(.el-button + .el-button) { margin-left: 0; }

.code-action {
  width: 28px;
  height: 28px;
  margin-left: 0;
  flex: none;
  color: var(--ink-3);
}

.code-action:hover { color: var(--ink); }

.cred-hint {
  color: var(--ink-3);
  font-size: 12px;
  line-height: 1.55;
}

.pw-row {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.pw-input { flex: 1; min-width: 0; }

.pw-row .el-button { flex: none; }

/* ---- 连接远程设备 ---- */

.connect-field {
  display: flex;
  flex-direction: column;
  gap: 6px;
}

.connect-row {
  display: flex;
  gap: 8px;
  align-items: stretch;
}

.connect-input { flex: 1; min-width: 0; }

.connect-input :deep(.el-input__inner) {
  font-family: var(--font-mono);
  font-size: 14px;
  letter-spacing: 0.07em;
}

.connect-row .el-button { flex: none; padding: 0 20px; }

.field-error {
  margin: 0;
  color: var(--st-fail);
  font-size: 12px;
  line-height: 1.45;
}

/* ---- 最近连接 ---- */

.recent-count {
  color: var(--ink-3);
  font-size: 12px;
}

.device-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.device-row {
  display: flex;
  align-items: center;
  gap: 8px;
  width: 100%;
  padding: 8px 10px;
  border: 1px solid var(--glass-border-color);
  border-radius: var(--r-md);
  background: rgba(var(--bg-surface-rgb), 0.5);
  color: var(--ink);
  text-align: left;
  transition: background 0.15s ease, border-color 0.15s ease;
}

.device-row:hover {
  border-color: var(--glass-border-color-hover);
  background: rgba(var(--bg-surface-rgb), 0.75);
}

.device-avatar {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 30px;
  height: 30px;
  flex: none;
  border: 1px solid var(--glass-border-color);
  border-radius: var(--r-md);
  background: rgba(var(--bg-surface-rgb), 0.5);
  color: var(--ink-2);
}

.device-avatar .el-icon { font-size: 15px; }

.device-main {
  display: flex;
  flex: 1;
  flex-direction: column;
  gap: 1px;
  min-width: 0;
}

.device-line1 {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.device-name {
  color: var(--ink);
  font-size: 12.5px;
  font-weight: 600;
}

.tag {
  flex: none;
  padding: 1px 6px;
  border-radius: 999px;
  background: var(--bg-inset);
  color: var(--ink-2);
  font-size: 11px;
  letter-spacing: 0.02em;
  white-space: nowrap;
}

.device-line2 {
  overflow: hidden;
  color: var(--ink-3);
  font-size: 12px;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.device-line2 .mono {
  color: var(--ink-2);
  letter-spacing: 0.03em;
}

.recent-empty {
  padding: 18px 12px;
  border: 1px dashed var(--glass-border-color);
  border-radius: var(--r-md);
  color: var(--ink-3);
  font-size: 12px;
  text-align: center;
}

.field__hint.is-invalid { color: var(--st-fail); }

/* ---- 响应式 ---- */

@media (max-width: 900px) {
  .remote-grid { grid-template-columns: minmax(0, 1fr); }
}

@media (max-width: 700px) {
  .remote-view { padding: 12px 4px 16px; }
  .id-digits { font-size: 28px; }
  .active-banner { flex-wrap: wrap; }
  .active-banner__trail { margin-left: 15px; }
}
</style>
