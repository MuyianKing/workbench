<script setup lang="ts">
/**
 * 通用卡片外壳：以项目卡为准，定义上 / 中 / 下三个插槽与左侧状态竖线。
 *
 * 三段插槽各自带容器，没提供的插槽连容器一起不渲染（`$slots` 判断沿用 EmptyState 的写法）。
 * 容器用 `display: contents`，让插槽里的元素直接成为根 flex 的子项 —— 调用方原本的
 * `margin-top: auto` / 行间距因此照常生效，不用为迁进外壳再改一遍布局。
 *
 * 状态竖线五档共享四色：`idle` 灰、`run` 琥珀（带流动高光）、`ok` 绿、`warn` 琥珀（静态，
 * 不动效）、`fail` 红。app 只有 `--st-idle/-run/-ok/-fail` 四个状态令牌，没有独立的 warn
 * 色；`warn` 与 `run` 同色，靠有没有高光区分「运行中」与「告警」。要新增第五种真颜色得先动
 * tokens.css 的全局设计系统，不在这张卡里偷偷加。
 */
import type { CardTone } from '@/status'

withDefaults(defineProps<{
  tone?: CardTone
  /** 整卡可点时才给手型与悬停位移；纯展示卡（如账号卡）传 false */
  interactive?: boolean
}>(), {
  tone: 'idle',
  interactive: true,
})
</script>

<template>
  <article
    class="base-card"
    :class="[`tone-${tone}`, { 'is-interactive': interactive }]"
    :role="interactive ? 'button' : undefined"
    :tabindex="interactive ? 0 : undefined"
  >
    <span class="base-card__rail" aria-hidden="true" />
    <div v-if="$slots.top" class="base-card__slot">
      <slot name="top" />
    </div>
    <div v-if="$slots.middle" class="base-card__slot">
      <slot name="middle" />
    </div>
    <div v-if="$slots.bottom" class="base-card__slot">
      <slot name="bottom" />
    </div>
  </article>
</template>

<style scoped>
.base-card {
  position: relative;
  display: flex;
  flex-direction: column;
  gap: var(--sp-2);
  padding: var(--sp-3) var(--sp-4) var(--sp-3) calc(var(--sp-4) + 4px);
  background-color: rgba(var(--bg-surface-rgb), var(--card-alpha, 1));
  backdrop-filter: var(--glass-filter);
  /**
   * 左沿让给状态竖线：宽度直接去掉，而不只是把颜色调成 transparent。
   * 背景默认铺到边框下（background-clip: border-box），一条 1px 的透明左边框
   * 会把卡片白底露成竖线左边一道浅线；padding-left 多留的 4px 是 3px 竖线 + 1px 边框。
   */
  border: 1px solid var(--glass-border-color);
  border-left-width: 0;
  border-radius: var(--r-lg);
  box-shadow: var(--shadow-card);
  overflow: hidden;
  transition: box-shadow 0.18s ease, border-color 0.18s ease, transform 0.18s ease;
}

.base-card.is-interactive {
  cursor: pointer;
}

.base-card.is-interactive:hover {
  border-color: var(--glass-border-color-hover);
  box-shadow: var(--shadow-hover);
  transform: translateY(-1px);
}

.base-card.is-interactive:focus-visible {
  outline: 2px solid var(--ink);
  outline-offset: 2px;
}

/* 插槽容器不占盒子：插槽里的元素直接排进根 flex，保留调用方原本的间距与 margin-top: auto */
.base-card__slot {
  display: contents;
}

/* ---------- 左侧状态竖线 ---------- */
.base-card__rail {
  position: absolute;
  inset: 0 auto 0 0;
  width: 3px;
  background: var(--rail-color, var(--st-idle));
  opacity: var(--rail-opacity, 0.35);
}

.tone-idle {
  --rail-color: var(--st-idle);
  --rail-opacity: 0.35;
}

.tone-run {
  --rail-color: var(--st-run);
  --rail-opacity: 1;
}

.tone-warn {
  --rail-color: var(--st-run);
  --rail-opacity: 1;
}

.tone-ok {
  --rail-color: var(--st-ok);
  --rail-opacity: 1;
}

.tone-fail {
  --rail-color: var(--st-fail);
  --rail-opacity: 1;
}

/* 流动高光只给「运行中」：告警是静态的，不该跟着动 */
.tone-run .base-card__rail::after {
  content: '';
  position: absolute;
  inset: 0;
  background: linear-gradient(180deg, transparent, #fff8, transparent);
  animation: rail-sweep 2.4s linear infinite;
}

@keyframes rail-sweep {
  from {
    transform: translateY(-100%);
  }
  to {
    transform: translateY(100%);
  }
}
</style>
