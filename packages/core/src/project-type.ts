/**
 * 项目类型：前端 Node 生态 / Java 后端 / 其他。
 *
 * 只按目录里的清单判定（package.json / pom.xml / build.gradle），不联网、不执行任何东西。
 * 老数据没有这个字段，展示与筛选用 `projectTypeOf` 兜底推断，不强制回写；
 * 在详情抽屉里重新识别过的项目会写回真实类型。
 */
export const PROJECT_TYPES = ['node', 'java', 'other'] as const

export type ProjectType = (typeof PROJECT_TYPES)[number]

/** 卡片类型标签与筛选下拉共用的文案 */
export const PROJECT_TYPE_LABELS: Record<ProjectType, string> = {
  node: 'Node',
  java: 'Java',
  other: '其他',
}

export function isProjectType(value: unknown): value is ProjectType {
  return PROJECT_TYPES.includes(value as ProjectType)
}

/** 手改数据文件写进来的非法值一律当「没有」，由 `projectTypeOf` 兜底 */
export function sanitizeProjectType(value: unknown): ProjectType | undefined {
  return isProjectType(value)
    ? value
    : undefined
}

/**
 * 展示 / 筛选用到的项目类型。
 *
 * 老数据文件没有 `projectType`：有 `package.json` 的多半是 Node 项目，明确没有的归到「其他」。
 * Java 只有扫描过才知道，所以存量项目要在详情抽屉里重新识别一次才会变成 `java`。
 */
export function projectTypeOf(project: {
  projectType?: ProjectType
  hasPackageJson?: boolean
}): ProjectType {
  const type = sanitizeProjectType(project.projectType)
  if (type)
    return type
  return project.hasPackageJson === false
    ? 'other'
    : 'node'
}
