<script setup lang="ts">
import { sanitizeZentaoPollMinutes } from '@workbench/zentao'
/**
 * 设置 · 禅道：部署地址、账号、密码（存 Windows 凭据管理器）与「测试连接 / 保存」，
 * 外加后台检查间隔。
 *
 * 地址与账号落 `workbench-data.json`（zentaoBaseUrl / zentaoAccount），密码只写凭据管理器、
 * 不回显；保存后由 store 重算顶栏入口是否显示并静默重立基线。测试连接不落配置。
 */
import { ref, watch } from 'vue'
import { useSettingsStore } from '@/stores/settings'
import { useZentaoStore } from '@/stores/zentao'
import { configSave, keyState, verify } from '@/workbench/zentao'

const props = defineProps<{ open: boolean }>()

const settings = useSettingsStore()
const zentao = useZentaoStore()

const baseUrlDraft = ref('')
const accountDraft = ref('')
const passwordDraft = ref('')
const keyConfigured = ref(false)
const testing = ref(false)
const saving = ref(false)
/** 测试 / 保存的结果一句话（成功或失败），就地显示不飘 toast */
const message = ref('')
const messageOk = ref(false)

async function refreshKeyState(): Promise<void> {
  const result = await keyState()
  keyConfigured.value = result.ok && result.data === true
}

/** 每次打开设置弹窗都按已保存的值重填草稿（密码永远空着：已存的那把读不回来） */
function load(): void {
  baseUrlDraft.value = settings.settings.zentaoBaseUrl
  accountDraft.value = settings.settings.zentaoAccount
  passwordDraft.value = ''
  message.value = ''
  messageOk.value = false
  void refreshKeyState()
}

watch(() => props.open, (open) => {
  if (open)
    load()
})

function validate(): string {
  if (!baseUrlDraft.value.trim())
    return '先填禅道部署地址'
  if (!accountDraft.value.trim())
    return '先填禅道账号'
  if (!passwordDraft.value && !keyConfigured.value)
    return '先填禅道密码'
  return ''
}

function showResult(ok: boolean, text: string): void {
  messageOk.value = ok
  message.value = text
}

async function testConnection(): Promise<void> {
  if (testing.value)
    return
  const invalid = validate()
  if (invalid) {
    showResult(false, invalid)
    return
  }
  testing.value = true
  message.value = ''
  try {
    const result = await verify(baseUrlDraft.value, accountDraft.value, passwordDraft.value)
    if (result.ok)
      showResult(true, '连接成功')
    else
      showResult(false, result.error ?? '连接失败')
  }
  finally {
    testing.value = false
  }
}

async function saveConfig(): Promise<void> {
  if (saving.value)
    return
  const invalid = validate()
  if (invalid) {
    showResult(false, invalid)
    return
  }
  saving.value = true
  message.value = ''
  try {
    const result = await configSave(baseUrlDraft.value, accountDraft.value, passwordDraft.value)
    if (!result.ok || !result.data) {
      showResult(false, result.error ?? '保存禅道配置失败')
      return
    }
    const normalized = result.data
    const account = accountDraft.value.trim()
    const saved = await settings.updateSettings({ zentaoBaseUrl: normalized, zentaoAccount: account })
    if (!saved) {
      showResult(false, '保存设置失败')
      return
    }
    baseUrlDraft.value = normalized
    accountDraft.value = account
    passwordDraft.value = ''
    keyConfigured.value = true
    await zentao.reloadConfig()
    showResult(true, '已保存')
  }
  finally {
    saving.value = false
  }
}

function savePollMinutes(value: number | undefined): void {
  void settings.updateSettings({
    zentaoPollMinutes: sanitizeZentaoPollMinutes(value),
  })
}
</script>

<template>
  <section class="pane">
    <div class="block">
      <h3 class="block__title">
        禅道
      </h3>

      <div class="row row--stack">
        <div class="row__text">
          <span class="row__label">部署地址</span>
          <span class="row__hint">禅道部署根地址（如 http://host:port/zentao/）；顶栏图标用它打开「我的地盘」</span>
        </div>
        <el-input
          v-model="baseUrlDraft"
          size="small"
          placeholder="http://host:port/zentao/"
          spellcheck="false"
        />
      </div>

      <div class="row row--stack">
        <div class="row__text">
          <span class="row__label">账号</span>
          <span class="row__hint">后台检查登录禅道 API 用的账号</span>
        </div>
        <el-input
          v-model="accountDraft"
          size="small"
          placeholder="禅道登录账号"
          spellcheck="false"
        />
      </div>

      <div class="row row--stack">
        <div class="row__text">
          <span class="row__label">密码</span>
          <span class="row__hint">存进 Windows 凭据管理器，不落明文；已配置后留空表示不修改</span>
        </div>
        <div class="key-row">
          <el-input
            v-model="passwordDraft"
            type="password"
            show-password
            size="small"
            :placeholder="keyConfigured ? '已配置，重填即覆盖' : '禅道登录密码'"
          />
          <span class="key-state" :class="{ 'is-ok': keyConfigured }">
            {{ keyConfigured ? '已配置' : '未配置' }}
          </span>
        </div>
      </div>

      <div class="row">
        <div class="row__text">
          <span class="row__label">连接</span>
          <span class="row__hint">测试连接会登录一次禅道 API，不保存配置</span>
        </div>
        <div class="actions">
          <el-button
            size="small"
            :loading="testing"
            :disabled="saving"
            @click="testConnection"
          >
            测试连接
          </el-button>
          <el-button
            type="primary"
            size="small"
            :loading="saving"
            :disabled="testing"
            @click="saveConfig"
          >
            保存
          </el-button>
        </div>
      </div>

      <p
        v-if="message"
        class="result"
        :class="messageOk ? 'is-ok' : 'is-error'"
        role="status"
      >
        {{ message }}
      </p>
    </div>

    <div class="block">
      <h3 class="block__title">
        后台检查
      </h3>

      <div class="row">
        <div class="row__text">
          <span class="row__label">检查间隔（分钟）</span>
          <span class="row__hint">0 = 关闭；到点取「指派给我的」Bug，有新增加才弹系统通知</span>
        </div>
        <el-input-number
          :model-value="settings.settings.zentaoPollMinutes"
          size="small"
          :min="0"
          :max="1440"
          :step="1"
          :precision="0"
          @change="savePollMinutes"
        />
      </div>

      <!-- 后台检查 / 通知失败时的原因：通知突然不响了，来这里看 -->
      <p v-if="zentao.error" class="row__error" role="alert">
        {{ zentao.error }}
      </p>
    </div>
  </section>
</template>

<style scoped>
.key-row {
  display: flex;
  align-items: center;
  gap: var(--sp-3);
}

.key-row > :first-child {
  flex: 1;
  min-width: 0;
}

.key-state {
  flex-shrink: 0;
  color: var(--ink-3);
  font-size: var(--fs-meta);
}

.key-state.is-ok {
  color: var(--st-ok);
}

.actions {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  flex-shrink: 0;
}

.result {
  margin: var(--sp-2) 0 0;
  font-size: var(--fs-meta);
  line-height: 1.7;
  overflow-wrap: anywhere;
}

.result.is-ok {
  color: var(--st-ok);
}

.result.is-error {
  color: var(--st-fail);
}
</style>
