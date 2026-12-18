<script setup lang="ts">
/**
 * 笔记正文的右键菜单。
 *
 * 编辑器那条工具带被藏起来了（见 NoteEditor），它那套动作搬到这里，
 * 形式是「分组图标按钮 + 直接动作行」：上面三排随手要用，底下是「插入表格」与
 * 「导出为 HTML」—— 都是直接点，不出二级菜单。
 *
 * 这个组件**只管摆和收**：每一项只记一个**动作名**（就是 Vditor 工具带上的项名），
 * 点下去经 `act` 交回 NoteEditor，由它去点工具带上那颗按钮 ——
 * 所以这里不认编辑器实例，也不知道 markdown 是怎么往返的。
 *
 * 三处细节是「点了真的有用」的前提：
 *  1. `mousedown` 必须 preventDefault：不这样，按下去的一瞬间焦点就从正文挪到按钮上，
 *     **选区没了**，于是「粗体」没有可加粗的东西；
 *  2. 位置贴指针但要夹回窗口内（useFloatingPosition 量好面板再夹）；
 *  3. 收起交给 `useFloatingDismiss`（左键点别处、右键别处、Esc、滚轮、窗口缩放 / 失焦）。
 *     **右键不关自己**：在正文里换个地方右击时，编辑器的 contextmenu 会紧接着在新位置重开，
 *     两件事在同一个事件里闭环，不会先消失再出现。
 */
import { computed, onMounted, ref } from 'vue'
import { useFloatingDismiss } from '@/composables/use-floating-dismiss'
import { useFloatingPosition } from '@/composables/use-floating-position'

/** 排成图标按钮的动作：名字给 NoteEditor 认，图标是 Vditor 那套 sprite 里的 id */
interface MenuAction {
  name: string
  label: string
  icon: string
}

const props = defineProps<{
  /** 打开的位置，视口坐标（取自 contextmenu 的 clientX / clientY） */
  x: number
  y: number
  /**
   * 不出现在菜单里的动作名。
   *
   * 笔记页与独立 Markdown 窗口都把大纲钉死在右侧（`outlinePinned`），菜单里再放一项「大纲」
   * 就能把它关成一条空栏 —— 两处都传 `['outline']` 进来。
   */
  hidden?: string[]
  /**
   * 右键时光标是否在表格的单元格里（NoteEditor 用 `focusInTable` 算好递过来）。
   *
   * 在表格里才摆出「表格」那一组：IR 模式没有表格工具条，行列的增删平时只能按
   * Vditor 自己那组快捷键，菜单把它们显式摆出来（动作名带 `table:` 前缀，归
   * NoteEditor 的 `execTable` 认领，与工具带动作不是一条路）。
   */
  inTable?: boolean
}>()

const emit = defineEmits<{
  /** 选中了一项；名字是工具带项名（`table:` 前缀的归 execTable，`export:html` 归 exportNote） */
  act: [name: string]
  close: []
}>()

/**
 * 图标按钮分三排：历史与视图 / 行内 / 块级。
 *
 * 图标 id 与 Vditor 工具带用的是同一套 sprite（随包的 `js/icons/ant.js` 把
 * `#vditor-icon-*` 注进 body），所以这里能直接引用 —— 大纲那一项借用的是 Vditor 自己的选法（align-center）。
 */
const GROUPS: MenuAction[][] = [
  [
    { name: 'undo', label: '撤销', icon: 'undo' },
    { name: 'redo', label: '重做', icon: 'redo' },
    { name: 'outline', label: '大纲', icon: 'align-center' },
    { name: 'fullscreen', label: '全屏切换', icon: 'fullscreen' },
  ],
  [
    { name: 'bold', label: '粗体', icon: 'bold' },
    { name: 'italic', label: '斜体', icon: 'italic' },
    { name: 'strike', label: '删除线', icon: 'strike' },
    { name: 'inline-code', label: '行内代码', icon: 'inline-code' },
    { name: 'link', label: '链接', icon: 'link' },
  ],
  [
    { name: 'quote', label: '引用', icon: 'quote' },
    { name: 'ordered-list', label: '有序列表', icon: 'ordered-list' },
    { name: 'list', label: '无序列表', icon: 'list' },
    { name: 'check', label: '任务列表', icon: 'check' },
    { name: 'line', label: '分隔线', icon: 'line' },
  ],
]

/**
 * 光标在表格里才出现的那一排：行列的增删（顺序照 Vditor 自己工具条的摆法）。
 *
 * 动作名带 `table:` 前缀 —— 它们不是工具带上的项，NoteEditor 按 `execTable` 分流；
 * 快捷键一并列在 label 里（菜单的 tooltip 用它）：这是这组动作唯一的键盘入口，
 * 常用的人不用每次都钻菜单。
 */
const TABLE_ACTIONS: MenuAction[] = [
  { name: 'table:row-after', label: '在下方插入行（Ctrl+=）', icon: 'insert-row' },
  { name: 'table:row-before', label: '在上方插入行（Ctrl+Shift+F）', icon: 'insert-rowb' },
  { name: 'table:col-after', label: '在右侧插入列（Ctrl+Shift+=）', icon: 'insert-column' },
  { name: 'table:col-before', label: '在左侧插入列（Ctrl+Shift+G）', icon: 'insert-columnb' },
  { name: 'table:row-delete', label: '删除行（Ctrl+-）', icon: 'delete-row' },
  { name: 'table:col-delete', label: '删除列（Ctrl+Shift+-）', icon: 'delete-column' },
]

/** 按 `hidden` 滤掉不许出现的项；整排都空了就不摆那一排（连分隔线一起）；表格排只在单元格里右键时摆 */
const groups = computed(() => {
  const hidden = props.hidden ?? []
  const base = props.inTable
    ? [...GROUPS, TABLE_ACTIONS]
    : GROUPS
  if (!hidden.length)
    return base
  return base
    .map(group => group.filter(action => !hidden.includes(action.name)))
    .filter(group => group.length > 0)
})

const panel = ref<HTMLDivElement | null>(null)

// 落点骨架（贴指针 + 夹回窗口）在 composables 里，与邮件清单行、目录树空白区共用
const { pos, place } = useFloatingPosition({
  x: () => props.x,
  y: () => props.y,
  panel: () => panel.value,
  follow: true,
})

function pick(name: string): void {
  emit('act', name)
  emit('close')
}

// 点别处 / 右键别处 / Esc / 滚轮 / 窗口变化都收起（骨架在 composables 里，与目录树那份共用）
useFloatingDismiss({
  panel: () => panel.value,
  onDismiss: () => emit('close'),
})

onMounted(place)
</script>

<template>
  <Teleport to="body">
    <div
      ref="panel"
      class="menu"
      :style="{ left: `${pos.left}px`, top: `${pos.top}px` }"
      role="menu"
      @mousedown.prevent
      @contextmenu.prevent
    >
      <template v-for="(group, index) in groups" :key="index">
        <div class="menu__grid" :style="{ '--cols': group.length }">
          <el-tooltip
            v-for="action in group"
            :key="action.name"
            :content="action.label"
            placement="top"
            :show-after="250"
          >
            <button
              class="menu__btn"
              type="button"
              role="menuitem"
              :aria-label="action.label"
              @click="pick(action.name)"
            >
              <svg class="menu__icon" aria-hidden="true">
                <use :href="`#vditor-icon-${action.icon}`" />
              </svg>
            </button>
          </el-tooltip>
        </div>
        <span class="menu__sep" />
      </template>

      <!-- 插入表格：原来是「插入」子菜单，现在直接一行 -->
      <button class="menu__action" type="button" role="menuitem" @click="pick('table')">
        <span class="sub__label">插入表格</span>
        <svg class="menu__action-icon" aria-hidden="true">
          <use href="#vditor-icon-table" />
        </svg>
      </button>
      <!-- 导出只有 HTML 一种：直接一行动作 -->
      <button class="menu__action" type="button" role="menuitem" @click="pick('export:html')">
        <span class="sub__label">导出为 HTML</span>
        <svg class="menu__action-icon" aria-hidden="true">
          <use href="#vditor-icon-export" />
        </svg>
      </button>
    </div>
  </Teleport>
</template>

<style scoped>
/*
 * 浮层卡片。
 * 底色取厚一档的玻璃（--glass-fill）—— 它压在正文的字上，所以底下那层必须被磨开
 * （backdrop-filter 之后只剩色块、认不出字）；早先写实底就是怕「透出底下的字」，
 * 真磨砂之后这个顾虑没有了。
 */
.menu {
  background: var(--glass-fill);
  backdrop-filter: var(--glass-filter);
  /* 四周那条线归设置里的「毛玻璃描边」（默认不画）；菜单里那些小按钮照旧 --border */
  border: 1px solid var(--glass-border-color);
  border-radius: var(--r-md);
  box-shadow: var(--shadow-pop);
}

.menu {
  position: fixed;
  /* 挂在 body 上（见模板里的 Teleport），比卡片与终端面板高，但仍在弹窗（EP 的 2000+）下面 */
  z-index: 1200;
  display: flex;
  flex-direction: column;
  gap: var(--sp-1);
  min-width: 196px;
  padding: var(--sp-2);
}

.menu__grid {
  display: grid;
  /* 列数跟着那一排的项数走（表格那排是 6 项，其余三排 5 项） */
  grid-template-columns: repeat(var(--cols, 5), 30px);
  gap: var(--sp-1);
}

.menu__btn {
  display: flex;
  align-items: center;
  justify-content: center;
  width: 30px;
  height: 30px;
  padding: 0;
  background: transparent;
  border: 1px solid var(--border);
  border-radius: var(--r-sm);
  color: var(--ink-2);
  cursor: pointer;
}

.menu__btn:hover {
  color: var(--ink);
  background: var(--bg-subtle);
  border-color: var(--border-strong);
}

.menu__icon {
  width: 15px;
  height: 15px;
  fill: currentColor;
}

.menu__sep {
  height: 1px;
  margin: var(--sp-1) 0;
  background: var(--border);
}

.sub__label {
  flex: 1 1 auto;
}

/* 直接动作行：插入表格 / 导出为 HTML（没有箭头、没有二级面板） */
.menu__action {
  display: flex;
  align-items: center;
  gap: var(--sp-2);
  width: 100%;
  height: 28px;
  padding: 0 var(--sp-2);
  background: transparent;
  border: 0;
  border-radius: var(--r-sm);
  font: inherit;
  font-size: var(--fs-body);
  color: var(--ink-2);
  text-align: left;
  cursor: pointer;
}

.menu__action:hover {
  color: var(--ink);
  background: var(--bg-subtle);
}

.menu__action-icon {
  width: 14px;
  height: 14px;
  fill: currentColor;
}
</style>
