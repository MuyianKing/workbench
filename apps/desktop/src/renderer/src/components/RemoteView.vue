<script setup lang="ts">
import type { RemoteDevice, RemoteState } from '@/types'
import { Connection, CopyDocument, Monitor, Refresh } from '@element-plus/icons-vue'
import { ElMessage } from 'element-plus'
import { computed, onActivated, onMounted, onUnmounted, ref } from 'vue'

/**
 * 远程协助页：本机设备 ID / 验证码 / 允许被控开关 + 连接别人的设备。
 *
 * 会话与信令都在 Rust 侧（`remote.rs` + `crates/ppdesk-*`），这里只读写通道；
 * 控制端画面走独立的 viewer 窗口（`remote-viewer.html`），由后台打开。
 */

const state = ref<RemoteState | null>(null)
const devices = ref<RemoteDevice[]>([])
const loadError = ref('')
const loading = ref(true)
const connectInput = ref('')
let unlistenState: (() => void) | null = null
let unlistenToast: (() => void) | null = null

const formattedId = computed(() => formatId(state.value?.deviceId ?? ''))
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
const connectDigits = computed(() => connectInput.value.replace(/\D/g, ''))
const canConnect = computed(() => connectDigits.value.length === 9)
const activeSessions = computed(() => state.value?.activeSessions ?? [])
const locked = computed(() => (state.value?.hostLockedUntil ?? 0) > Date.now())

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

async function copyId(): Promise<void> {
  if (!state.value?.deviceId)
    return
  const result = await window.workbench.copyRemoteText(formattedId.value)
  if (result.ok)
    ElMessage.success('已复制设备 ID')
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
}

async function connectTo(target?: string): Promise<void> {
  const raw = (target ?? connectInput.value).replace(/\D/g, '')
  if (raw.length !== 9) {
    ElMessage.warning('请输入 9 位设备 ID')
    return
  }
  if (raw === state.value?.deviceId) {
    ElMessage.warning('不能远程控制本机')
    return
  }
  const result = await window.workbench.connectRemote(raw)
  if (!result.ok)
    ElMessage.error(result.error ?? '发起连接失败')
}

function onDeviceClick(device: RemoteDevice): void {
  connectInput.value = formatId(device.id)
  void connectTo(device.id)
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
  void enter()
})

onActivated(() => {
  void enter()
})

onUnmounted(() => {
  unlistenState?.()
  unlistenToast?.()
})
</script>

<template>
  <main class="remote-view page">
    <header class="page-head">
      <div class="page-head__title">
        <div class="eyebrow">
          远程协助
        </div>
        <h1>远程协助</h1>
        <p class="page-sub">
          把本机 ID 和验证码告诉对方，对方就能看画面、操作鼠标键盘；也可以输入对方的 ID 去连接
        </p>
      </div>
      <div class="page-head__side">
        <span class="status-pill" :class="online ? 'is-online' : 'is-offline'">
          <i class="dot" />
          {{ online ? '已连接服务器' : '连接服务器中…' }}
        </span>
      </div>
    </header>

    <p v-if="loadError" class="note">
      {{ loadError }}
    </p>

    <p v-if="activeSessions.length" class="active-banner">
      当前有 {{ activeSessions.length }} 个远程会话进行中：{{
        activeSessions.map(s => `${s.role === 'host' ? '对方控制本机' : '正在控制'} ${formatId(s.peerId)}`).join('、')
      }}
    </p>

    <div class="grid">
      <section class="panel">
        <header class="panel__head">
          <h3><el-icon><Monitor /></el-icon>本设备</h3>
          <el-switch
            v-model="allowRemote"
            :disabled="loading"
            active-text="允许他人远程协助"
          />
        </header>

        <div class="local-body" :class="{ 'is-off': !allowRemote }">
          <div class="field">
            <span class="field__label">本设备 ID</span>
            <div class="id-row">
              <b class="big-id mono">{{ state?.deviceId ? formattedId : (online ? '分配中…' : '连接服务器中…') }}</b>
              <el-button text :icon="CopyDocument" :disabled="!state?.deviceId" @click="copyId">
                复制
              </el-button>
            </div>
          </div>

          <div class="field">
            <span class="field__label">验证方式</span>
            <el-select v-model="verifyMode" size="small" class="mode-select">
              <el-option label="仅使用临时验证码" value="temp" />
              <el-option label="仅使用固定密码" value="fixed" />
              <el-option label="临时验证码和固定密码" value="both" />
            </el-select>
          </div>

          <div v-if="verifyMode !== 'fixed'" class="field">
            <span class="field__label">临时验证码</span>
            <div class="code-row">
              <b class="big-code mono">{{ codeVisible ? tempCode : '••••••••' }}</b>
              <el-button text size="small" @click="codeVisible = !codeVisible">
                {{ codeVisible ? '隐藏' : '显示' }}
              </el-button>
              <el-button text size="small" :icon="Refresh" @click="refreshCode">
                刷新
              </el-button>
            </div>
          </div>

          <div v-if="verifyMode !== 'temp'" class="field">
            <span class="field__label">固定密码</span>
            <div class="code-row">
              <el-input
                v-model="password"
                size="small"
                type="password"
                show-password
                :placeholder="state?.hasFixedPassword ? '已设置（输入新密码可替换）' : '6-32 位字母数字和英文符号'"
                class="pw-input"
              />
              <el-button size="small" :loading="passwordBusy" @click="savePassword">
                {{ password.trim() ? '保存' : (state?.hasFixedPassword ? '清除' : '保存') }}
              </el-button>
            </div>
          </div>

          <p v-if="locked" class="warn">
            验证失败次数过多，已暂停接受连接 10 分钟
          </p>

          <div class="actions">
            <el-button type="primary" :icon="CopyDocument" :disabled="!state?.deviceId" @click="copyShare">
              复制并分享
            </el-button>
            <span class="hint">
              {{ state?.refreshAfterSession ? '每次远控结束自动刷新验证码' : '验证码不会自动刷新' }}
            </span>
          </div>
        </div>
      </section>

      <section class="panel">
        <header class="panel__head">
          <h3><el-icon><Connection /></el-icon>连接远程设备</h3>
        </header>

        <div class="connect-row">
          <el-input
            :model-value="connectInput"
            size="large"
            placeholder="输入对方的 9 位设备 ID"
            maxlength="11"
            @update:model-value="onConnectInput"
            @keyup.enter="connectTo()"
          />
          <el-button type="primary" size="large" :disabled="!canConnect" @click="connectTo()">
            连接
          </el-button>
        </div>

        <div class="recent">
          <div class="recent__head">
            <span>最近连接</span>
            <span class="recent__count">{{ devices.length }} 台</span>
          </div>
          <div v-if="devices.length === 0" class="recent-empty">
            还没有连接记录
          </div>
          <div v-else class="device-grid">
            <button
              v-for="device in devices"
              :key="device.id"
              type="button"
              class="device-card"
              @click="onDeviceClick(device)"
            >
              <span class="device-card__top">
                <span class="device-card__name truncate">{{ device.remark || device.name || '未命名设备' }}</span>
                <i
                  class="dot"
                  :class="device.online === true ? 'is-online' : (device.online === false ? 'is-offline' : 'is-unknown')"
                />
              </span>
              <span class="device-card__id mono">{{ formatId(device.id) }}</span>
              <span class="device-card__meta">
                {{ device.platform || '未知系统' }} · {{ formatWhen(device.lastConnectedAt) }}
                <template v-if="device.savedPassword">
                  · 已保存密码
                </template>
              </span>
            </button>
          </div>
        </div>
      </section>
    </div>

    <footer class="page-foot">
      <i class="dot" />
      <span>画面走 WebRTC 点对点，验证码不离开本机、服务器无法离线穷举</span>
      <span class="page-foot__time">
        服务器 {{ state?.serverUrl || '—' }}
        <template v-if="state?.serverInsecure">
          · 未加密
        </template>
      </span>
    </footer>
  </main>
</template>

<style scoped>
.remote-view {
  gap: 18px;
  padding: 14px 8px 16px;
  overflow: auto;
}

.remote-view::-webkit-scrollbar { width: 10px; height: 10px; }

.page-head {
  display: flex;
  align-items: flex-end;
  justify-content: space-between;
  gap: 24px;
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

.page-sub {
  margin: 6px 0 0;
  color: var(--ink-3);
  font-size: 12px;
}

.status-pill {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 4px 10px;
  border: 1px solid var(--glass-border-color);
  border-radius: 999px;
  background: rgba(var(--bg-surface-rgb), var(--card-alpha, 1));
  color: var(--ink-2);
  font-size: 11px;
  white-space: nowrap;
}

.dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: var(--st-idle);
  flex: none;
}

.status-pill.is-online .dot,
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

.active-banner {
  margin: 0;
  padding: 10px 14px;
  border: 1px solid var(--st-ok);
  border-radius: var(--r-md);
  background: rgba(var(--bg-surface-rgb), var(--card-alpha, 1));
  color: var(--ink);
  font-size: 12px;
  font-weight: 550;
}

.grid {
  display: grid;
  grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
  gap: var(--card-gap, 12px);
  align-items: start;
}

@media (max-width: 980px) {
  .grid { grid-template-columns: minmax(0, 1fr); }
}

.panel {
  padding-bottom: var(--sp-4);
}

.local-body { display: flex; flex-direction: column; gap: 14px; transition: opacity 0.18s ease; }
.local-body.is-off { opacity: 0.55; }

.field { display: flex; flex-direction: column; gap: 6px; }

.field__label {
  color: var(--ink-3);
  font-size: 11px;
  letter-spacing: 0.02em;
}

.id-row,
.code-row {
  display: flex;
  align-items: center;
  gap: 6px;
  min-width: 0;
}

.big-id {
  color: var(--ink);
  font-size: 24px;
  font-weight: 650;
  letter-spacing: 0.04em;
  white-space: nowrap;
}

.big-code {
  color: var(--ink);
  font-size: 20px;
  font-weight: 650;
  letter-spacing: 0.08em;
  white-space: nowrap;
}

.mode-select { width: 220px; max-width: 100%; }
.pw-input { width: 220px; max-width: 100%; }

.actions {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
  margin-top: 2px;
}

.hint { color: var(--ink-3); font-size: 11px; }

.connect-row {
  display: flex;
  gap: 8px;
  align-items: stretch;
}

.connect-row :deep(.el-input) { flex: 1 1 auto; }

.recent { display: flex; flex-direction: column; gap: 8px; }

.recent__head {
  display: flex;
  justify-content: space-between;
  align-items: center;
  color: var(--ink-2);
  font-size: 12px;
  font-weight: 550;
}

.recent__count { color: var(--ink-3); font-weight: 400; font-size: 11px; }

.recent-empty {
  padding: 18px 12px;
  border: 1px dashed var(--glass-border-color);
  border-radius: var(--r-md);
  color: var(--ink-3);
  font-size: 12px;
  text-align: center;
}

.device-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(200px, 1fr));
  gap: 8px;
}

.device-card {
  display: flex;
  flex-direction: column;
  gap: 4px;
  align-items: stretch;
  padding: 10px 12px;
  border: 1px solid var(--glass-border-color);
  border-radius: var(--r-md);
  background: rgba(var(--bg-surface-rgb), var(--card-alpha, 1));
  color: var(--ink);
  cursor: pointer;
  text-align: left;
  transition: border-color 0.18s ease, box-shadow 0.18s ease;
}

.device-card:hover {
  border-color: var(--glass-border-color-hover);
  box-shadow: var(--shadow-hover);
}

.device-card__top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}

.device-card__name { font-size: 13px; font-weight: 600; }
.device-card__id { color: var(--ink-2); font-size: 12px; letter-spacing: 0.03em; }
.device-card__meta { color: var(--ink-3); font-size: 11px; }

.page-foot {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 2px;
  color: var(--ink-3);
  font-size: 11px;
}

.page-foot__time { margin-left: auto; white-space: nowrap; }
</style>
