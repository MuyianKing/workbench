import { describe, expect, it } from 'vitest'
import { languageOf, splitHighlightedLines } from './highlight'

describe('languageOf', () => {
  it('按扩展名认出常见语言', () => {
    expect(languageOf('src/app.ts')).toBe('typescript')
    expect(languageOf('src/app.vue')).toBe('xml')
    expect(languageOf('styles/main.scss')).toBe('scss')
    expect(languageOf('pom.xml')).toBe('xml')
    expect(languageOf('README.md')).toBe('markdown')
  })

  it('扩展名不分大小写', () => {
    expect(languageOf('Foo.JS')).toBe('javascript')
    expect(languageOf('Data.JSON')).toBe('json')
  })

  it('无后缀与特殊文件名', () => {
    expect(languageOf('Dockerfile')).toBe('dockerfile')
    expect(languageOf('deploy/Dockerfile.dev')).toBe('dockerfile')
    expect(languageOf('Makefile')).toBe('makefile')
    expect(languageOf('.bashrc')).toBe('bash')
    expect(languageOf('CMakeLists.txt')).toBe('cmake')
  })

  it('隐藏文件不当成扩展名，未知后缀与空路径回 null', () => {
    expect(languageOf('.gitignore')).toBeNull()
    expect(languageOf('data.bin')).toBeNull()
    expect(languageOf('')).toBeNull()
  })
})

describe('splitHighlightedLines', () => {
  it('没有标签时与 split(\\n) 一致（含末尾空行）', () => {
    expect(splitHighlightedLines('a\nb\n')).toEqual(['a', 'b', ''])
    expect(splitHighlightedLines('')).toEqual([''])
  })

  it('单行 span 不动', () => {
    const html = '<span class="hljs-keyword">const</span> a = 1\n<span class="hljs-number">1</span>'
    expect(splitHighlightedLines(html)).toEqual([
      '<span class="hljs-keyword">const</span> a = 1',
      '<span class="hljs-number">1</span>',
    ])
  })

  it('跨行 span 在行尾闭合、下一行重开，颜色不断', () => {
    const html = '<span class="hljs-comment">/* a\nb */</span>\nconst x'
    expect(splitHighlightedLines(html)).toEqual([
      '<span class="hljs-comment">/* a</span>',
      '<span class="hljs-comment">b */</span>',
      'const x',
    ])
  })

  it('嵌套 span 按栈重开', () => {
    const html = '<span class="hljs-meta"># <span class="hljs-keyword">a\nb</span></span>'
    expect(splitHighlightedLines(html)).toEqual([
      '<span class="hljs-meta"># <span class="hljs-keyword">a</span></span>',
      '<span class="hljs-meta"><span class="hljs-keyword">b</span></span>',
    ])
  })

  it('转义实体不算标签', () => {
    const html = '<span class="hljs-string">&lt;div&gt;\n&amp;</span>'
    expect(splitHighlightedLines(html)).toEqual([
      '<span class="hljs-string">&lt;div&gt;</span>',
      '<span class="hljs-string">&amp;</span>',
    ])
  })
})
