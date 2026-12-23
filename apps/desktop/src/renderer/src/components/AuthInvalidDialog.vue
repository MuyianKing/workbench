<script setup lang="ts">
/**
 * OAuth 凭据失效提示：续期被平台明确拒绝（refresh_token 无效 / 已撤销）时弹一次。
 * 同步仍会退回系统 git 凭据，但登录账号的自动续期已经用不了，需要用户重新登录。
 */
import { computed } from 'vue'
import AppDialog from '@/components/AppDialog.vue'
import { useAuthInvalid } from '@/composables/use-auth-invalid'

const invalid = useAuthInvalid()
const open = computed({
  get: () => invalid.open.value,
  set: (value) => {
    if (!value)
      invalid.dismiss()
  },
})

const names = computed(() => invalid.providers.value.map(invalid.label).join('、'))
</script>

<template>
  <AppDialog
    v-model="open"
    title="登录凭据已失效"
    width="440"
    align-center
    :close-on-click-modal="!invalid.loggingIn.value"
    :close-on-press-escape="!invalid.loggingIn.value"
  >
    <p class="lead">
      {{ names }} 的登录凭据已失效，同步无法用它自动续期。请重新登录以恢复同步。
    </p>
    <p class="sub">
      本机数据不会丢失；重新登录后会接着用原来的同步仓库。
    </p>
    <template #footer>
      <el-button :disabled="Boolean(invalid.loggingIn.value)" @click="invalid.dismiss()">
        稍后
      </el-button>
      <el-button
        type="primary"
        :loading="Boolean(invalid.loggingIn.value)"
        @click="invalid.relogin(invalid.providers.value[0])"
      >
        去重新登录
      </el-button>
    </template>
  </AppDialog>
</template>

<style scoped>
.lead {
  margin: 0;
  line-height: 1.6;
}

.sub {
  margin: var(--sp-3) 0 0;
  color: var(--el-text-color-secondary);
  font-size: var(--el-font-size-small);
  line-height: 1.5;
}
</style>
