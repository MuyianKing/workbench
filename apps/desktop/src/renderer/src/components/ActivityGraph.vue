<script setup lang="ts">
import type { ActivityDay } from '@workbench/core'
import { buildActivityCalendar, describeDay, monthLabels } from '@workbench/core'
/**
 * 首页的活跃度图 —— 完全照 GitHub 贡献图的样子：一列一周、一行一周中的一天、
 * 53 列铺满一年，颜色深浅表示当天做了多少件事。
 *
 * 深浅那四档**跟着主题色走**（从 `--el-color-primary` 掺出来，见下面 `.graph` 那段说明）：
 * 没配主题色时是灰阶，配了就是那个色相的一整条色阶。
 *
 * 数据来自 store.activity（YYYY-MM-DD → 当天的总次数），是几个来源相加的结果：
 * 启动 / 打包、记一条工作日志、新建一篇笔记、AI 助手跑完一轮、知识库整理一次。
 * **只算用户主动发起、且成了的那些**：安装依赖、自定义命令、停止、失败与后台轮询都不计入 ——
 * 活跃度回答的是「这段时间用得勤不勤」，不是「跑得顺不顺」。
 *
 * 格子有多深只看总数；**是些什么事写在悬停提示里**（store.activityDays 的分项，
 * 见 packages/core 的 describeDay）—— 一个数画不出「今天是在写东西还是在跑项目」。
 * 记一笔的动作分散在各自的模块里（workbench/activity.ts 是那个统一的出口）。
 */
import { computed, nextTick, onActivated, onMounted, ref } from 'vue'
import PanelLoading from '@/components/PanelLoading.vue'
import { useWallClock } from '@/composables/use-wall-clock'
import { useProjectsStore } from '@/stores/projects'

const store = useProjectsStore()
const { dayStart } = useWallClock()

/** 横向滚动容器：默认要停在最右，先看到今天 */
const scrollEl = ref<HTMLElement | null>(null)

/**
 * 滚到最右。列的宽度是固定的像素（--cell），不依赖字体加载，
 * 所以挂载后量到的 scrollWidth 就是最终宽度，不用等 resize 再补一次。
 * 横轴末端固定是今天，往后新数据也只是把今天的格子填上，图不会变宽。
 */
function scrollToLatest(): void {
  const el = scrollEl.value
  if (el)
    el.scrollLeft = el.scrollWidth
}

/**
 * 两条路都要接住：
 * - 首页被 KeepAlive 包着，切走的页面 DOM 会被整个摘下、切回时再插回去，横向滚动位置会被
 *   浏览器重置回最左，所以每次回到首页都要靠 onActivated 再滚一次；
 * - 快捷面板里这张卡片不在 KeepAlive 里，onActivated 根本不会触发，只有 onMounted 会跑。
 */
onMounted(() => void nextTick(scrollToLatest))
onActivated(() => void nextTick(scrollToLatest))

/** 一列从上到下是周日到周六，只在周一 / 周三 / 周五标一下（GitHub 的做法） */
const WEEKDAY_LABELS = ['', 'Mon', '', 'Wed', '', 'Fri', '']

/**
 * 横轴末端是今天，所以拿 dayStart（今天 00:00，跨天变一次）当基准 ——
 * 用每秒跳的 clock 的话，371 个格子会被每秒重铺一遍。
 */
const calendar = computed(() => buildActivityCalendar(store.activity, dayStart.value))
const months = computed(() => monthLabels(calendar.value.weeks))

/** 格子的悬停提示：日期 + 那天做了些什么（一个来源就直接说那个来源，几个来源先说总数） */
function tipOf(day: ActivityDay): string {
  if (day.future)
    return ''
  const [year, month, date] = day.date.split('-')
  const label = `${year}年${Number(month)}月${Number(date)}日`
  return `${label} · ${describeDay(day.count, store.activityDays[day.date] ?? {})}`
}
</script>

<template>
  <article class="panel" style="padding-bottom:0">
    <header class="panel__head">
      <span class="eyebrow">活跃度</span>
      <span class="graph__total mono">
        {{ store.ready ? `过去一年共 ${calendar.total} 次操作` : '读取中…' }}
      </span>
    </header>

    <!--
      首次取数没回来前不画格子：371 个空格摆在那就是「这一年一次都没跑过」，
      是一句错话 —— 先说一声正在读。
    -->
    <PanelLoading v-if="!store.ready" text="正在读取活跃度…" />

    <template v-else>
      <div class="graph">
        <div class="graph__dows" aria-hidden="true">
          <span v-for="(label, i) in WEEKDAY_LABELS" :key="i" class="graph__dow">
            {{ label }}
          </span>
        </div>

        <div ref="scrollEl" class="graph__scroll">
          <div class="graph__months">
            <span v-for="(label, i) in months" :key="i" class="graph__month">{{ label }}</span>
          </div>

          <div
            class="graph__grid"
            role="img"
            :aria-label="`过去一年共 ${calendar.total} 次操作`"
          >
            <div v-for="(week, wi) in calendar.weeks" :key="wi" class="graph__week">
              <i
                v-for="day in week.days"
                :key="day.date"
                class="cell"
                :class="[`is-${day.level}`, { 'is-future': day.future }]"
                :title="tipOf(day)"
              />
            </div>
          </div>
        </div>
      </div>

      <!--
        下方一行：连续 / 最长 / 活跃天数 / 单日峰值。
        这四个数与上面的格子同源（同一个 calendar），回答的是「这一年怎么样」——
        上面那行总数只说「跑了多少次」，说不出一段段连着用的日子。
        一条记录都没有时整行不画：四个 0 摆在那里没有任何信息量。
      -->
      <p v-if="calendar.total" class="graph__stats">
        <span class="stat"><i>连续</i><b class="mono">{{ calendar.streak }} 天</b></span>
        <span class="stat"><i>最长</i><b class="mono">{{ calendar.bestStreak }} 天</b></span>
        <span class="stat"><i>活跃</i><b class="mono">{{ calendar.activeDays }} 天</b></span>
        <span class="stat"><i>单日最多</i><b class="mono">{{ calendar.max }} 次</b></span>
      </p>
    </template>
  </article>
</template>

<style scoped>
.graph {
  /* 一格的边长与间隙：12px × 53 列 ≈ 636px，窄窗口时下面横向滚动 */
  --cell: 10px;
  --gap: 2px;
  --col-gap: 5px;
  /* 星期标签列的宽度：要放得下 Mon / Wed / Fri 三个字母 */
  --dow-w: 26px;
  /* 月份标签行的高度 + 下边距，星期列靠它对齐到网格 */
  --months-h: 18px;

  /* 星期标签固定在左，只有网格随滚动条横向滚动 */
  display: flex;
  gap: var(--col-gap);
  /* 卡片被拖矮时图自己竖着滚，不会被卡片裁掉半行 */
  min-height: 0;
  overflow-y: auto;

  /**
   * 深浅五档：**从主题色掺出来** —— 四档是主色按 38 / 60 / 80 / 100% 掺进空格子那一档
   * （`--bg-inset`），掺得越少那天做得越少，最深一档就是主题色本身。
   *
   * **底色取的是空格子那一档，不是面底色（纯白）**：浅色主题色掺进白色就被白色吃掉了。
   * 亮绿 #6fb684 掺 20% 出来是 #e2f0e6，与空格子的 #e8eaee 只差几个色阶 —— 10px 的方块上
   * 等于没画，「一年里只做了一件事」看起来和「一年什么都没做」一模一样（2026-10-30 就是这么
   * 被当成「活跃度不显示了」的）。从空格子起掺，第一档相对「这天没动手」就一定有台阶，
   * 四档之间的间距也不再被白色稀释。
   *
   * 为什么不直接用 Element Plus 那族 `--el-color-primary-light-N`：那几档是给**悬停底色**用的
   * （亮色往白里混、暗色往画布色里混，比例固定），而 tokens.css 里那套中性灰还是手调过的
   * ——它的 light-5 已经到七成主色，拿它当数据色阶，中间两档会明显偏深、四档的间距也不匀。
   * 这里要的是一条「掺得越少越浅」的等比色阶，所以比例自己定。
   *
   * **没配主题色时主色就是中性色**（亮色近黑、暗色近白，见 tokens.css 的 --el-color-primary），
   * 于是这一页仍旧是灰阶的样子；配了主题色（比如绿色）它就整条跟着走，与设置里那颗色一致。
   * 图里的颜色只表达「多与少」，不表达运行状态 —— 所以不上 --st-* 那套状态色。
   */
  --lv-0: var(--bg-inset);
  --lv-1: color-mix(in srgb, var(--el-color-primary) 38%, var(--bg-inset));
  --lv-2: color-mix(in srgb, var(--el-color-primary) 60%, var(--bg-inset));
  --lv-3: color-mix(in srgb, var(--el-color-primary) 80%, var(--bg-inset));
  --lv-4: var(--el-color-primary);
}

/*
 * 53 列在窄栏里必然横向溢出，滚动能力保留（触摸板 / Shift+滚轮），横杆本身也画出来 ——
 * 窄栏里光看截图分不清「就这么多」和「后面还有」，得有个东西明说这里能拖。
 *
 * 外观走 global.css 里那套：**槽位常占着、滑块平时透明、指针移进来才浮现**。
 * 常占位这一条是必须的 —— 悬停时才让横杆出现，它会占掉 10px，
 * 网格底部（以及整张图的高度）就得跟着往上跳一下；占着位、只换颜色，就没有这一下。
 * 代价是图下方常留一条 10px 的空槽（这张卡片把 .panel 的 padding-bottom 压成了 0，
 * 正好由这条空槽抵着卡片下沿，看不太出来）。
 */
.graph__scroll {
  flex: 1;
  min-width: 0;
  overflow-x: auto;
  /* 别写 scrollbar-width: none 之类的标准属性：Chromium 里它比 ::-webkit-scrollbar 优先级高，
     一写就把整条滚动条连同占位一起拿掉，「悬停才浮现」也就无从谈起了 */
}

.graph__months,
.graph__grid {
  display: grid;
  grid-auto-flow: column;
  grid-auto-columns: var(--cell);
  column-gap: var(--gap);
}

.graph__months {
  margin-bottom: 4px;
  height: calc(var(--months-h) - 4px);
}

.graph__month {
  min-width: 0;
  font-family: var(--font-mono);
  font-size: var(--fs-micro);
  line-height: 14px;
  color: var(--ink-3);
  white-space: nowrap;
}

.graph__dows {
  display: grid;
  grid-template-rows: repeat(7, var(--cell));
  row-gap: var(--gap);
  /* 与月份标签行等高对齐，让标签正好落在各自的网格行上 */
  margin-top: var(--months-h);
  flex-shrink: 0;
  width: var(--dow-w);
}

.graph__dow {
  font-family: var(--font-mono);
  font-size: var(--fs-micro);
  line-height: var(--cell);
  text-align: right;
  color: var(--ink-3);
  white-space: nowrap;
}

.graph__week {
  display: grid;
  grid-template-rows: repeat(7, var(--cell));
  row-gap: var(--gap);
}

.cell {
  width: var(--cell);
  height: var(--cell);
  border-radius: 2px;
  background: var(--lv-0);
}

.cell.is-1 {
  background: var(--lv-1);
}

.cell.is-2 {
  background: var(--lv-2);
}

.cell.is-3 {
  background: var(--lv-3);
}

.cell.is-4 {
  background: var(--lv-4);
}

/* 未来日期只占位：留着它最后一列才是完整的七个格 */
.cell.is-future {
  background: transparent;
}

/* ---------- 右上角统计 ---------- */
.graph__total {
  font-size: var(--fs-micro);
  color: var(--ink-3);
}

/* ---------- 下方那行统计 ---------- */
/*
 * 卡片把 .panel 的 padding-bottom 压成了 0（那条空槽原来由图的横向滚动槽抵着），
 * 现在最后一项变成了这里，得自己把这圈留白补回来。
 *
 * `margin-top: auto` 把它**贴到卡片下沿**：卡片是自适应的，吃掉剩余高度后会比图高出一大截，
 * 不推下去的话这行字就悬在卡片中间、底下空一片，看着像没渲染完（截图里一眼能看出来）。
 * 卡片被压矮时没有可分配的剩余空间，这条自动外边距自然塌成 0，它就贴在图的下面。
 */
.graph__stats {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  /* 横向间距大一些：四组数字挨着排会读成一句话 */
  gap: 4px var(--sp-4);
  flex-shrink: 0;
  margin: 0;
  margin-top: -5px;
  padding-bottom: var(--sp-2);
  font-size: var(--fs-meta);
  justify-content: space-between;
}

.graph__stats .stat {
  display: inline-flex;
  align-items: baseline;
  gap: 4px;
}

.graph__stats i {
  font-style: normal;
  font-size: var(--fs-micro);
  color: var(--ink-3);
}

.graph__stats b {
  font-weight: 600;
}
</style>
