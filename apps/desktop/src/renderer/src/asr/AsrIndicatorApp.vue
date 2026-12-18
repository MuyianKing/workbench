<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
/**
 * 语音识别指示窗：按按下热键那一刻的键盘焦点分两种形态（见 asr.rs 的 MODE_*）。
 *
 * 模式 0（焦点在输入框）：96×36 纯穿透胶囊（声波 + 麦克风），实时打字到输入框，
 *   Esc / Enter 结束。前端只轮询响度画波。
 * 模式 1（焦点不在输入框）：白色气泡显示实时文字（下方小三角指向胶囊），不打字；
 *   写剪贴板成功后气泡收起，胶囊变成绿底白字小提示「✓ 已复制到剪贴板」，2s 后收窗。
 *
 * 数据链：Rust 把响度 / 累积文字 / 模式 / 复制提示存进 AsrState，这里每 120ms
 *   invoke asr_indicator_state 轮询（请求-响应必达；eval / 事件在真机上不可靠，
 *   踩过两次），响度做 EMA 平滑后写 --lv，相位由 rAF 连续滚动。不做语音活动判定。
 *   显隐由 Rust 直接 show/hide（asr_indicator.rs）。
 */

const host = ref<HTMLElement | null>(null)
const level = ref(0)
const text = ref('')
const mode = ref(0)
const copied = ref(false)
let timer = 0
let raf = 0
let smooth = 0

/** 诊断上报的最后手段：window.workbench 缺失时绕过适配层直接调原始 invoke。 */
function reportDiag(message: string): void {
  const raw = window.__TAURI_INTERNALS__?.invoke ?? window.__TAURI__?.core?.invoke
  if (raw)
    void raw('frontend_error', { message }).catch(() => {})
}

/** 相位滚动：~10 rad/s（约 0.63s 一个整波），只写一个 CSS 变量，条高交给 CSS 算。 */
function roll(t: number): void {
  host.value?.style.setProperty('--wave', ((t * 0.01) % (Math.PI * 2)).toFixed(3))
  raf = requestAnimationFrame(roll)
}

/** 面板上方显示的文字：太长时截断，避免撑破窗口。 */
const displayText = computed(() => {
  const t = text.value
  return t.length > 60
    ? `${t.slice(0, 60)}…`
    : t
})

onMounted(() => {
  try {
    void reportDiag(
      `[asr-indicator] 页面就绪 v=bubble visibility=${document.visibilityState} tauri=${Boolean(window.__TAURI__)}`,
    )
    raf = requestAnimationFrame(roll)
    timer = window.setInterval(() => {
      void window.workbench.asrIndicatorState().then((state) => {
        mode.value = state.mode
        text.value = state.text
        copied.value = state.copied
        // Rust 存的是 0.1 精度（0~1000），除回 10 = 真 rms（0~100）
        const rms = (Number(state.level) || 0) / 10
        // EMA 平滑：120ms 轮询之间响度不跳变，波浪过渡自然
        smooth = smooth * 0.55 + rms * 0.45
        level.value = smooth
      })
    }, 120)
  }
  catch (err) {
    reportDiag(`[asr-indicator] 挂载失败：${String(err)} visibility=${document.visibilityState}`)
  }
})

onBeforeUnmount(() => {
  window.clearInterval(timer)
  cancelAnimationFrame(raf)
})
</script>

<template>
  <div
    ref="host"
    class="asr-indicator"
    :class="{ 'is-interactive': mode === 1 }"
    :style="{ '--lv': String(level) }"
  >
    <!-- 模式 1（焦点不在输入框）：白色气泡显示实时文字，下方小三角指向胶囊 -->
    <div v-if="mode === 1 && !copied" class="bubble">
      <span class="bubble-text">{{ displayText || '正在聆听…' }}</span>
      <span class="bubble-arrow" />
    </div>

    <!-- 胶囊：模式 0 是绿色声波胶囊；模式 1 录音中是绿色胶囊，复制后变绿底白字提示 -->
    <div class="capsule-wrap" :class="{ 'is-copied': copied }">
      <template v-if="copied">
        <span class="copied-check">✓</span>
        <span class="copied-label">已复制到剪贴板</span>
      </template>
      <template v-else>
        <div class="eq">
          <span v-for="i in 5" :key="`l${i}`" class="eq-bar" />
        </div>

        <svg
          class="mic"
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          stroke-width="2"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true"
        >
          <rect x="9" y="2.5" width="6" height="11" rx="3" fill="currentColor" stroke="none" />
          <path d="M5.5 10.5a6.5 6.5 0 0 0 13 0" />
          <line x1="12" y1="17" x2="12" y2="20.5" />
          <line x1="8.5" y1="20.5" x2="15.5" y2="20.5" />
        </svg>

        <div class="eq eq--right">
          <span v-for="i in 5" :key="`r${i}`" class="eq-bar" />
        </div>
      </template>
    </div>
  </div>
</template>

<style scoped>
/* 窗口尺寸严格等于内容：模式 0 = 96×36，模式 1 = 320×150（见 asr_indicator.rs）。 */
.asr-indicator {
  box-sizing: border-box;
  width: 96px;
  height: 36px;
  display: flex;
  flex-direction: column;
  align-items: center;
  justify-content: flex-end;
  overflow: hidden;
  color: #ffffff;
  /* 响度振幅（--lv = 真 rms，0.1 精度）：地板 0.2，饱和点 2.2（灵敏度旋钮）。 */
  --loud: min(1, max(0, var(--lv, 0) - 0.2) / 2);
}

.asr-indicator.is-interactive {
  width: 320px;
  height: 150px;
}

/* 模式 1 的白色气泡：文字 + 下方小三角指向胶囊。 */
.bubble {
  position: relative;
  box-sizing: border-box;
  width: 280px;
  margin-bottom: 14px;
  padding: 16px 18px 26px;
  border-radius: 14px;
  background: #ffffff;
  box-shadow: 0 2px 12px rgb(0 0 0 / 8%);
  color: #1f2329;
}

.bubble-text {
  font-size: 15px;
  line-height: 1.5;
  word-break: break-all;
}

/* 小三角：绝对定位在气泡底部中央，指向下面的胶囊。 */
.bubble-arrow {
  position: absolute;
  left: 50%;
  bottom: -6px;
  width: 12px;
  height: 12px;
  background: #ffffff;
  transform: translateX(-50%) rotate(45deg);
  border-radius: 2px;
}

/* 胶囊：录音中绿色，复制后绿底白字提示。 */
.capsule-wrap {
  box-sizing: border-box;
  width: 96px;
  height: 36px;
  flex: 0 0 auto;
  display: flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  padding: 0 9px;
  border-radius: 18px;
  background: linear-gradient(135deg, #12d06f 0%, #07c160 55%, #06ad56 100%);
  box-shadow: inset 0 1px 0 rgb(255 255 255 / 30%);
  white-space: nowrap;
}

/* 复制成功：绿底白字小胶囊（用户口径：绿底白字，不要浅绿底深字），胶囊变宽装下文案。 */
.capsule-wrap.is-copied {
  width: 156px;
  gap: 6px;
  background: linear-gradient(135deg, #12d06f 0%, #07c160 55%, #06ad56 100%);
  box-shadow: inset 0 1px 0 rgb(255 255 255 / 30%);
  color: #ffffff;
}

.copied-check {
  font-size: 14px;
  font-weight: 700;
  line-height: 1;
}

.copied-label {
  font-size: 12px;
  font-weight: 600;
}

.mic {
  width: 20px;
  height: 20px;
  flex: 0 0 auto;
}

.eq {
  display: flex;
  align-items: center;
  gap: 3px;
  /* 胶囊 36px 高，eq 给它 34px，竖条最高 33px（3 基线 + 30 振幅），上下各留 1.5px 呼吸。 */
  height: 34px;
  flex: 0 0 auto;
}

/* 竖条 2px 宽。高度 = 基线 3px + 响度振幅 × (0.5+0.5·cos) × 30px：
   波谷贴回 3px、波峰冲到 33px；振幅归零时缩回 3px 小圆点。
   圆角锁 999px。相位每帧更新，不配 height transition（会糊）。 */
.eq-bar {
  width: 2px;
  height: calc(3px + var(--loud, 0) * (0.5 + 0.5 * cos(var(--wave, 0) + var(--ph, 0))) * 30px);
  border-radius: 999px;
  background: currentColor;
}

/* 左侧相位递增（0→3.6），右侧反序（3.6→0）实现镜像；不用 scaleX(-1)。 */
.eq-bar:nth-child(1) { --ph: 0; }
.eq-bar:nth-child(2) { --ph: 0.9; }
.eq-bar:nth-child(3) { --ph: 1.8; }
.eq-bar:nth-child(4) { --ph: 2.7; }
.eq-bar:nth-child(5) { --ph: 3.6; }
.eq--right .eq-bar:nth-child(1) { --ph: 3.6; }
.eq--right .eq-bar:nth-child(2) { --ph: 2.7; }
.eq--right .eq-bar:nth-child(3) { --ph: 1.8; }
.eq--right .eq-bar:nth-child(4) { --ph: 0.9; }
.eq--right .eq-bar:nth-child(5) { --ph: 0; }
</style>
