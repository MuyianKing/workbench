<script setup lang="ts">
import type { AppSettings, AsrConfigState } from '@/types'
import { ElMessage } from 'element-plus'
/** 设置 · 语音识别：热键开关、凭据状态，外加一块「边说边出字」的测试区。 */
import { onBeforeUnmount, onMounted, ref } from 'vue'
import HotkeyField from '@/components/HotkeyField.vue'
import { useSettingsStore } from '@/stores/settings'

const settings = useSettingsStore()
const config = ref<AsrConfigState | null>(null)

// 测试区：实时文本、录音状态、最近一次的完整结果
const recording = ref(false)
const liveText = ref('')
const lastText = ref('')
const lastError = ref('')
const cooling = ref(false) // 停止后的短暂冷却，避免立刻又开麦撞上收尾

let offText: (() => void) | null = null
let offState: (() => void) | null = null
let offDone: (() => void) | null = null
let offError: (() => void) | null = null

onMounted(async () => {
  const result = await window.workbench.asrConfigState()
  config.value = result.ok && result.data
    ? result.data
    : { ready: false, error: result.error ?? null }

  offText = window.workbench.onAsrText(({ text }) => {
    liveText.value = text
  })
  offState = window.workbench.onAsrState(({ recording: r }) => {
    recording.value = r
  })
  offDone = window.workbench.onAsrDone(({ text }) => {
    recording.value = false
    lastText.value = text
    if (text)
      liveText.value = text
  })
  offError = window.workbench.onAsrError(({ message }) => {
    recording.value = false
    lastError.value = message
  })
})

onBeforeUnmount(() => {
  offText?.()
  offState?.()
  offDone?.()
  offError?.()
})

/** 改热键 / 开关后整批重装（register_hotkeys 是「先全清再逐条注册」） */
async function saveHotkeys(patch: Partial<AppSettings>): Promise<void> {
  await settings.updateSettings(patch)
  const result = await window.workbench.applyHotkeys()
  if (!result.ok)
    ElMessage.warning(result.error)
}

async function toggleTest(): Promise<void> {
  if (cooling.value)
    return
  lastError.value = ''
  if (!recording.value)
    liveText.value = ''
  if (recording.value) {
    // 停止：立刻进入冷却，等后端把麦克风关干净再允许下一次。
    cooling.value = true
    setTimeout(() => {
      cooling.value = false
    }, 1200)
  }
  const result = await window.workbench.asrToggle()
  if (!result.ok)
    ElMessage.error(result.error)
}
</script>

<template>
  <section class="pane">
    <div class="block">
      <h3 class="block__title">
        语音识别
      </h3>

      <div class="row">
        <div class="row__text">
          <span class="row__label">启用语音识别</span>
          <span class="row__hint">按热键开始录音，再说一遍停止——转写结果自动写进剪贴板。默认关闭。</span>
        </div>
        <el-switch
          :model-value="settings.settings.asrEnabled"
          size="small"
          @update:model-value="(value: unknown) => saveHotkeys({ asrEnabled: Boolean(value) })"
        />
      </div>

      <div class="row row--stack">
        <div class="row__text">
          <span class="row__label">语音识别快捷键</span>
          <span class="row__hint">按一下开始录音，再按一下停止并复制文字。</span>
        </div>
        <HotkeyField
          :model-value="settings.settings.asrHotkey"
          :disabled="!settings.settings.asrEnabled"
          allow-bare
          @update:model-value="(value: string) => saveHotkeys({ asrHotkey: value })"
        />
      </div>
    </div>

    <div class="block">
      <h3 class="block__title">
        语音测试
      </h3>
      <div class="row row--stack">
        <div class="row__text">
          <span class="row__label">试一下</span>
          <span class="row__hint">点一下开始说话，文字会实时冒出来；再点一下停止，完整结果写进剪贴板。</span>
        </div>
        <div class="test-actions">
          <el-button
            :type="recording ? 'danger' : 'primary'"
            size="small"
            :disabled="cooling"
            @click="toggleTest"
          >
            {{ recording ? '停止录音' : (cooling ? '收尾中…' : '开始录音') }}
          </el-button>
          <span class="test-state" :class="{ 'is-recording': recording }">
            {{ recording ? '● 正在听…' : (liveText ? '已停止' : '未开始') }}
          </span>
        </div>
      </div>
      <div v-if="liveText || lastError" class="test-result">
        <p v-if="liveText" class="test-result__text">
          {{ liveText }}
        </p>
        <p v-if="lastError" class="test-result__error">
          {{ lastError }}
        </p>
        <p v-if="lastText && !recording" class="test-result__meta">
          已写入剪贴板
        </p>
      </div>
      <div v-else class="test-empty">
        点「开始录音」说一句话，这里会边说边出字。
      </div>
    </div>

    <div class="block">
      <h3 class="block__title">
        凭据
      </h3>
      <div class="row row--stack">
        <div class="row__text">
          <span class="row__label">腾讯云 API 密钥</span>
          <span
            class="row__hint"
            :class="{ row__error: config && !config.ready }"
          >
            {{
              config === null
                ? '正在检查…'
                : config.ready
                  ? '已就绪：oauth.local.json 里的 asr（AppID / SecretId / SecretKey）都已配置。'
                  : (config.error || '凭据未配置，功能不可用。')
            }}
          </span>
          <span class="row__hint">
            在应用目录 apps/desktop/src-tauri/oauth.local.json 里填 asr 的 appid、secretId、secretKey
            （可选 engine，默认 16k_zh），然后重新构建应用才生效。密钥不写进数据文件、不入库。
          </span>
        </div>
      </div>
    </div>
  </section>
</template>

<style scoped>
.test-actions {
  display: flex;
  align-items: center;
  gap: var(--sp-3);
}

.test-state {
  font-size: var(--fs-meta);
  color: var(--ink-3);
}

.test-state.is-recording {
  color: var(--el-color-danger);
}

.test-result {
  margin-top: var(--sp-3);
  padding: var(--sp-3);
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  background: var(--bg-subtle);
  min-height: 3em;
}

.test-result__text {
  margin: 0;
  font-size: var(--fs-body);
  line-height: 1.6;
  white-space: pre-wrap;
  word-break: break-all;
}

.test-result__error {
  margin: 0 0 var(--sp-2);
  color: var(--el-color-danger);
  font-size: var(--fs-meta);
}

.test-result__meta {
  margin: var(--sp-2) 0 0;
  color: var(--ink-3);
  font-size: var(--fs-meta);
}

.test-empty {
  margin-top: var(--sp-3);
  color: var(--ink-3);
  font-size: var(--fs-meta);
}
</style>
