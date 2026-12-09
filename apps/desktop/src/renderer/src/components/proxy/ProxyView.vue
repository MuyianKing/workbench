<script setup lang="ts">
import type { ProxyAccess, ProxyPreset, ProxyProvider, ProxyStatus } from '@/types'
import { CopyDocument, Delete, Key, Plus, Refresh, Setting } from '@element-plus/icons-vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { computed, onActivated, onMounted, ref } from 'vue'
import { copyText } from '@/clipboard'
import AppDialog from '@/components/AppDialog.vue'
import BaseCard from '@/components/BaseCard.vue'
import { proxyAccess, proxyAutoStartSet, proxyKeyClear, proxyKeySet, proxyModelsRefresh, proxyPresets, proxyProviderAdd, proxyProviderRemove, proxyProviders, proxyProviderSetEnabled, proxyRotateKey, proxyStart, proxyStatus, proxyStop } from '@/workbench/proxy'

/**
 * 通用网关页：一个窗口里管所有 OpenAI 兼容上游（DeepSeek / OpenCode Zen 等）。
 *
 * 与 TBuddy 页分开：这里没有账号池、积分、签到、指纹清洗 —— 只是「配置几个上游 +
 * 起一个本地反代」。服务名即路由前缀（/<name>/v1/...），密钥只写凭据管理器，
 * 界面拿不到明文。页首那排状态与启停常驻，接入信息（地址 / 网关密钥）收进弹层。
 */

const status = ref<ProxyStatus | null>(null)
const providers = ref<ProxyProvider[]>([])
const presets = ref<ProxyPreset[]>([])
const access = ref<ProxyAccess | null>(null)
const busy = ref(false)
const accessOpen = ref(false)
const addOpen = ref(false)

const running = computed(() => status.value?.running === true)
const port = ref(17880)

async function refresh(): Promise<void> {
  const [statusResult, providersResult] = await Promise.all([proxyStatus(), proxyProviders()])
  if (statusResult.ok && statusResult.data) {
    status.value = statusResult.data
    port.value = statusResult.data.port
  }
  if (providersResult.ok && providersResult.data)
    providers.value = providersResult.data
}

async function toggle(): Promise<void> {
  if (busy.value)
    return
  busy.value = true
  try {
    const result = running.value ? await proxyStop() : await proxyStart(port.value)
    if (!result.ok) {
      ElMessage.error(result.error)
      return
    }
    if (!running.value && typeof result.data === 'number')
      port.value = result.data
    await refresh()
  }
  finally {
    busy.value = false
  }
}

async function openAccess(): Promise<void> {
  const result = await proxyAccess()
  if (result.ok && result.data)
    access.value = result.data
  accessOpen.value = true
}

async function rotateKey(): Promise<void> {
  const result = await proxyRotateKey()
  if (!result.ok) {
    ElMessage.error(result.error)
    return
  }
  if (access.value && result.data)
    access.value.apiKey = result.data
  ElMessage.success('密钥已更换')
}

async function toggleAutoStart(enabled: boolean): Promise<void> {
  const result = await proxyAutoStartSet(enabled)
  if (!result.ok) {
    ElMessage.error(result.error)
    return
  }
  if (status.value)
    status.value.autoStart = enabled
}

async function toggleProvider(name: string, enabled: boolean): Promise<void> {
  const result = await proxyProviderSetEnabled(name, enabled)
  if (result.ok && result.data)
    providers.value = result.data
  else if (!result.ok)
    ElMessage.error(result.error)
}

async function removeProvider(name: string): Promise<void> {
  try {
    await ElMessageBox.confirm(`移除服务「${name}」？已保存的 API Key 不会删除。`, '移除服务', { type: 'warning' })
  }
  catch {
    return
  }
  const result = await proxyProviderRemove(name)
  if (result.ok && result.data)
    providers.value = result.data
  else if (!result.ok)
    ElMessage.error(result.error)
}

async function refreshModels(name: string): Promise<void> {
  const result = await proxyModelsRefresh(name)
  if (!result.ok) {
    ElMessage.error(result.error)
    return
  }
  const provider = providers.value.find(p => p.name === name)
  if (provider && result.data) {
    provider.models = result.data
    ElMessage.success(`已获取 ${result.data.length} 个模型`)
  }
}

onMounted(async () => {
  await Promise.all([refresh(), loadPresets()])
})
onActivated(refresh)

async function loadPresets(): Promise<void> {
  const result = await proxyPresets()
  if (result.ok && result.data)
    presets.value = result.data
}

// 添加服务的弹层：挑预设或自定义，填 Key，加进来
const form = ref({ preset: '', name: '', label: '', baseUrl: '', apiFormat: 'openai-completions', key: '' })

function pickPreset(preset: ProxyPreset): void {
  form.value.preset = preset.name
  form.value.name = preset.name
  form.value.label = preset.label
  form.value.baseUrl = preset.baseUrl
}

async function addProvider(): Promise<void> {
  if (!form.value.name || !form.value.baseUrl) {
    ElMessage.warning('请填服务名与 Base URL')
    return
  }
  busy.value = true
  try {
    const added = await proxyProviderAdd(
      form.value.name.trim(),
      form.value.label.trim() || form.value.name.trim(),
      form.value.baseUrl.trim(),
      form.value.apiFormat,
    )
    if (!added.ok) {
      ElMessage.error(added.error)
      return
    }
    if (form.value.key.trim()) {
      const saved = await proxyKeySet(form.value.name.trim(), form.value.key.trim())
      if (!saved.ok) {
        ElMessage.error(saved.error)
        return
      }
    }
    if (added.data)
      providers.value = added.data
    addOpen.value = false
    form.value = { preset: '', name: '', label: '', baseUrl: '', apiFormat: 'openai-completions', key: '' }
    ElMessage.success('服务已添加')
  }
  finally {
    busy.value = false
  }
}

async function openKeyDialog(provider: ProxyProvider): Promise<void> {
  try {
    const { value } = await ElMessageBox.prompt(
      `为「${provider.label}」填 API Key（只写本机凭据管理器，界面读不回明文；留空则清除已存的）。`,
      '配置 API Key',
      { inputType: 'password', inputPlaceholder: provider.keySet ? '已配置，输入以覆盖' : 'sk-...' },
    )
    if (value === undefined || value === null)
      return
    const result = value.trim()
      ? await proxyKeySet(provider.name, value.trim())
      : await proxyKeyClear(provider.name)
    if (!result.ok) {
      ElMessage.error(result.error)
      return
    }
    provider.keySet = Boolean(value.trim())
    ElMessage.success(value.trim() ? 'API Key 已保存' : 'API Key 已清除')
  }
  catch {
    // 用户取消
  }
}
</script>

<template>
  <div class="proxy">
    <header class="proxy__head">
      <div class="proxy__title">
        <h2>通用网关</h2>
        <span class="proxy__sub">OpenAI 兼容上游统一出口 · 127.0.0.1</span>
      </div>
      <div class="proxy__run">
        <button class="proxy__status" type="button" @click="openAccess">
          <span class="proxy__dot" :class="running ? 'is-on' : ''" />
          {{ running ? '运行中' : '已停止' }}
          <span class="proxy__addr">127.0.0.1:{{ port }}</span>
        </button>
        <el-button size="small" :loading="busy" @click="toggle">
          {{ running ? '停止' : '启动' }}
        </el-button>
      </div>
    </header>

    <div class="proxy__bar">
      <el-switch
        :model-value="status?.autoStart ?? true"
        size="small"
        @update:model-value="toggleAutoStart"
      />
      <span class="proxy__bar-label">随程序启动</span>
      <el-button size="small" :icon="Plus" @click="addOpen = true">
        添加服务
      </el-button>
    </div>

    <div class="proxy__cards">
      <BaseCard
        v-for="provider in providers"
        :key="provider.name"
        :tone="provider.enabled ? 'ok' : 'idle'"
        :interactive="false"
        class="proxy-card"
      >
        <template #top>
          <div class="proxy-card__head">
            <div class="proxy-card__name">
              <strong>{{ provider.label }}</strong>
              <code>{{ provider.name }}</code>
            </div>
            <el-switch
              :model-value="provider.enabled"
              size="small"
              @update:model-value="(value: unknown) => toggleProvider(provider.name, Boolean(value))"
            />
          </div>
        </template>
        <template #middle>
          <div class="proxy-card__url truncate">
            {{ provider.baseUrl }}
          </div>
          <div class="proxy-card__meta">
            <span>模型 {{ provider.models.length }}</span>
            <span :class="provider.keySet ? 'is-key' : 'is-nokey'">
              {{ provider.keySet ? 'Key 已配置' : '未配 Key' }}
            </span>
          </div>
        </template>
        <template #bottom>
          <div class="proxy-card__actions">
            <el-button size="small" text :icon="Key" @click="openKeyDialog(provider)">
              Key
            </el-button>
            <el-button size="small" text :icon="Refresh" @click="refreshModels(provider.name)">
              模型
            </el-button>
            <el-button size="small" text :icon="Delete" @click="removeProvider(provider.name)">
              移除
            </el-button>
          </div>
        </template>
      </BaseCard>

      <div v-if="providers.length === 0" class="proxy__empty panel">
        <p>还没有服务。点「添加服务」接入 DeepSeek 或 OpenCode Zen。</p>
      </div>
    </div>

    <!-- 接入信息弹层：地址与网关密钥，配客户端时抄一次 -->
    <AppDialog v-model="accessOpen" title="接入信息" width="560" align-center penetrable>
      <div class="access">
        <div class="access__row">
          <span class="access__label">API 地址</span>
          <code class="access__value truncate">{{ access?.baseUrl ?? '尚未启动' }}</code>
          <el-button size="small" text :icon="CopyDocument" :disabled="!access" @click="access && copyText(access.baseUrl, '地址')" />
        </div>
        <div class="access__row">
          <span class="access__label">网关密钥</span>
          <code class="access__value truncate">{{ access?.apiKey || '尚未生成' }}</code>
          <el-button size="small" text :icon="Setting" :disabled="!access" @click="rotateKey" />
        </div>
        <div class="access__hint">
          客户端把 Base URL 填成 <code>{{ access?.baseUrl ?? 'http://127.0.0.1:17880/v1' }}/&lt;服务名&gt;</code>，
          密钥填上面的网关密钥。各服务的模型在各自服务卡上「模型」里拉。
        </div>
      </div>
      <template #footer>
        <el-button @click="accessOpen = false">
          关闭
        </el-button>
      </template>
    </AppDialog>

    <!-- 添加服务弹层 -->
    <AppDialog v-model="addOpen" title="添加服务" width="520" align-center penetrable>
      <div class="add-form">
        <div class="add-form__presets">
          <el-button
            v-for="preset in presets"
            :key="preset.name"
            size="small"
            :type="form.preset === preset.name ? 'primary' : 'default'"
            @click="pickPreset(preset)"
          >
            {{ preset.label }}
          </el-button>
        </div>
        <div class="add-form__row">
          <span class="add-form__label">服务名</span>
          <el-input v-model="form.name" size="small" placeholder="deepseek" />
        </div>
        <div class="add-form__row">
          <span class="add-form__label">显示名</span>
          <el-input v-model="form.label" size="small" placeholder="DeepSeek" />
        </div>
        <div class="add-form__row">
          <span class="add-form__label">Base URL</span>
          <el-input v-model="form.baseUrl" size="small" placeholder="https://api.deepseek.com/v1" />
        </div>
        <div class="add-form__row">
          <span class="add-form__label">API Key</span>
          <el-input v-model="form.key" size="small" type="password" show-password placeholder="只写本机凭据管理器" />
        </div>
      </div>
      <template #footer>
        <el-button @click="addOpen = false">
          取消
        </el-button>
        <el-button type="primary" :loading="busy" @click="addProvider">
          添加
        </el-button>
      </template>
    </AppDialog>
  </div>
</template>

<style scoped>
.proxy {
  display: flex;
  flex-direction: column;
  gap: var(--sp-4);
  height: 100%;
  min-height: 0;
  padding: var(--sp-4);
  overflow-y: auto;
}

.proxy__head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex: none;
}

.proxy__title h2 {
  margin: 0;
  font-size: var(--fs-title);
}

.proxy__sub {
  color: var(--ink-3);
  font-size: var(--fs-meta);
}

.proxy__run {
  display: flex;
  align-items: center;
  gap: var(--sp-3);
}

.proxy__status {
  display: inline-flex;
  align-items: center;
  gap: var(--sp-2);
  border: 0;
  background: transparent;
  color: var(--ink);
  cursor: pointer;
  font-size: var(--fs-body);
}

.proxy__dot {
  width: 8px;
  height: 8px;
  border-radius: 50%;
  background: var(--st-idle);
}

.proxy__dot.is-on {
  background: var(--st-ok);
}

.proxy__addr {
  color: var(--ink-3);
  font-family: var(--font-mono);
}

.proxy__bar {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex: none;
}

.proxy__bar-label {
  color: var(--ink-3);
  font-size: var(--fs-meta);
  margin-right: auto;
}

.proxy__cards {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(280px, 1fr));
  gap: var(--card-gap, 10px);
}

.proxy-card__head,
.proxy-card__meta,
.proxy-card__actions {
  display: flex;
  align-items: center;
  justify-content: space-between;
}

.proxy-card__name {
  display: flex;
  align-items: baseline;
  gap: var(--sp-2);
}

.proxy-card__name code {
  color: var(--ink-3);
  font-size: var(--fs-meta);
}

.proxy-card__url {
  color: var(--ink-2);
  font-size: var(--fs-meta);
}

.proxy-card__meta {
  justify-content: flex-start;
  gap: var(--sp-4);
  color: var(--ink-3);
  font-size: var(--fs-meta);
}

.proxy-card__meta .is-key {
  color: var(--st-ok);
}

.proxy-card__meta .is-nokey {
  color: var(--st-run);
}

.proxy-card__actions {
  justify-content: flex-end;
  gap: var(--sp-1);
}

.proxy__empty {
  padding: var(--sp-5);
  color: var(--ink-3);
}

.access,
.add-form {
  display: flex;
  flex-direction: column;
  gap: var(--sp-3);
}

.access__row,
.add-form__row {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
}

.access__label,
.add-form__label {
  width: 96px;
  flex: none;
  color: var(--ink-3);
  font-size: var(--fs-meta);
}

.access__value {
  flex: 1;
  font-family: var(--font-mono);
}

.access__hint {
  color: var(--ink-3);
  font-size: var(--fs-meta);
  line-height: 1.6;
}

.add-form__presets {
  display: flex;
  gap: var(--sp-2);
}
</style>
