<script setup lang="ts">
import type { EnvRuntimeId } from '@workbench/environment'
import type { EnvRuntime } from '@/types'
import { computed } from 'vue'
import EnvGlyph from './EnvGlyph.vue'

/**
 * 运行时卡片：**只展示，不给操作**。
 *
 * Node / Java / Python 的版本、来源、包管理 / 编译器和安装路径都来自本机探测；
 * 没有「升级 / 切换版本」的按钮 —— 这页不替用户改环境，只把现在的样子摆出来。
 */
const props = defineProps<{ runtime: EnvRuntime }>()

const status = computed(() => {
  if (!props.runtime.executable)
    return { text: '未检测到', tone: 'idle' }
  if (!props.runtime.version)
    return { text: '版本读取失败', tone: 'warn' }
  return { text: '已就绪', tone: 'ok' }
})

const toolLabel = computed(() => props.runtime.toolLabel || '工具')
const glyphKind = computed(() => props.runtime.id as EnvRuntimeId)
const pathText = computed(() => props.runtime.executable || props.runtime.note || '—')
const pathTitle = computed(() => props.runtime.executable || props.runtime.note || '')
</script>

<template>
  <article class="panel runtime-card">
    <header class="runtime-card__head">
      <span class="icon-tile">
        <EnvGlyph :kind="glyphKind" />
      </span>
      <span class="runtime-card__name">{{ runtime.name }}</span>
      <span v-if="runtime.tag" class="tag">{{ runtime.tag }}</span>
      <span class="runtime-card__status" :class="`is-${status.tone}`" :title="runtime.note || ''">
        <i class="dot" />
        {{ status.text }}
      </span>
    </header>

    <div class="runtime-card__version">
      <span class="mono num">{{ runtime.version || '—' }}</span>
    </div>

    <div class="runtime-card__meta">
      <span class="meta-item"><span class="k">来源</span><span class="v">{{ runtime.source || '—' }}</span></span>
      <span class="sep">·</span>
      <span class="meta-item"><span class="k">{{ toolLabel }}</span><span class="v mono">{{ runtime.tool || '—' }}</span></span>
      <span class="sep">·</span>
      <span class="meta-item"><span class="k">架构</span><span class="v mono">{{ runtime.arch }}</span></span>
    </div>

    <div class="runtime-card__path" :title="pathTitle">
      <span class="path-k">安装路径</span>
      <span class="path-v mono">{{ pathText }}</span>
    </div>
  </article>
</template>

<style scoped>
/* 身份色由父级（EnvView）按 .env-node / .env-java / .env-python 给到根节点上，
   这里只消费 --env-accent*；状态色仍取 --st-*，两套不混。
   卡片本身吃 .panel 的玻璃与描边，只加一层极淡的左上角身份晕，不再画上沿彩条。 */
.runtime-card {
  display: flex;
  flex-direction: column;
  gap: 0;
  padding: 15px 16px 14px;
  background-image: radial-gradient(
    220px 92px at 0% 0%,
    color-mix(in srgb, var(--env-accent) 11%, transparent),
    transparent 72%
  );
  transition: border-color 0.15s ease, box-shadow 0.2s var(--ease-out);
}

.runtime-card:hover {
  border-color: var(--glass-border-color-hover);
  box-shadow: var(--shadow-hover);
}

.runtime-card__head {
  display: flex;
  align-items: center;
  gap: 9px;
  min-width: 0;
}

.icon-tile {
  display: grid;
  flex: none;
  place-items: center;
  width: 32px;
  height: 32px;
  padding: 8px;
  border-radius: 9px;
  background: color-mix(in srgb, var(--env-accent) 14%, transparent);
  color: var(--env-accent);
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--env-accent) 12%, transparent);
}

.runtime-card__name {
  overflow: hidden;
  color: var(--ink);
  font-size: var(--fs-body);
  font-weight: 600;
  text-overflow: ellipsis;
  white-space: nowrap;
}

/* 版本标签不再做成色块：一枚弱一档的小字，跟名称同一行 */
.tag {
  flex: none;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  font-weight: 600;
  letter-spacing: 0.04em;
  white-space: nowrap;
}

.runtime-card__status {
  display: inline-flex;
  flex: none;
  align-items: center;
  gap: 5px;
  margin-left: auto;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  white-space: nowrap;
}

.dot {
  flex: none;
  width: 5px;
  height: 5px;
  border-radius: 50%;
  background: var(--st-idle);
}

.runtime-card__status.is-ok .dot { background: var(--st-ok); }
.runtime-card__status.is-warn .dot { background: var(--st-run); }
.runtime-card__status.is-warn { color: var(--st-run); }
.runtime-card__status.is-idle .dot { background: var(--st-idle); }

.runtime-card__version {
  margin-top: 15px;
  color: var(--ink);
  font-size: 22px;
  font-weight: 600;
  letter-spacing: -0.02em;
  line-height: 1;
}

/* 来源 / 工具 / 架构：一行读过去，标签弱、值强，中间用间隔号分开 */
.runtime-card__meta {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 4px 7px;
  margin: 14px 0 var(--sp-4);
  font-size: var(--fs-meta);
}

.meta-item {
  display: inline-flex;
  align-items: baseline;
  gap: 5px;
  min-width: 0;
  white-space: nowrap;
}

.meta-item .k {
  color: var(--ink-3);
  font-size: var(--fs-micro);
  letter-spacing: 0.04em;
}

.meta-item .v {
  overflow: hidden;
  color: var(--ink-2);
  font-size: var(--fs-meta);
  font-weight: 500;
  text-overflow: ellipsis;
}

.meta-item .v.mono { font-size: var(--fs-micro); }

.sep {
  color: var(--ink-3);
  opacity: 0.6;
}

.runtime-card__path {
  display: flex;
  align-items: baseline;
  gap: 8px;
  min-width: 0;
  margin-top: auto;
  padding-top: 12px;
  border-top: 1px solid var(--border);
  overflow: hidden;
  color: var(--ink-3);
  font-size: var(--fs-micro);
  white-space: nowrap;
}

.path-k { flex: none; }
.path-v {
  min-width: 0;
  overflow: hidden;
  color: var(--ink-3);
  font-family: var(--font-mono);
  font-size: var(--fs-micro);
  text-overflow: ellipsis;
}
</style>
