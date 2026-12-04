import { describe, expect, it } from 'vitest'
import { scriptCommandFor, scriptKindOf, scriptPathFor } from './script-command'

describe('scriptKindOf', () => {
  it('按扩展名识别脚本类型', () => {
    expect(scriptKindOf('start.bat')).toBe('bat')
    expect(scriptKindOf('start.CMD')).toBe('cmd')
    expect(scriptKindOf('start.ps1')).toBe('ps1')
    expect(scriptKindOf('start.sh')).toBe('sh')
    expect(scriptKindOf('app.jar')).toBe('jar')
    expect(scriptKindOf('app.exe')).toBe('exe')
    expect(scriptKindOf('readme')).toBe('other')
  })
})

describe('scriptCommandFor', () => {
  it('bat / cmd / exe 直接执行', () => {
    expect(scriptCommandFor('start-ruoyi.bat').command).toBe('start-ruoyi.bat')
    expect(scriptCommandFor('bin\\start.cmd').command).toBe('bin\\start.cmd')
    expect(scriptCommandFor('tool.exe').command).toBe('tool.exe')
  })

  it('ps1 / jar / sh 按各自的方式执行', () => {
    expect(scriptCommandFor('start.ps1').command).toBe('powershell -NoProfile -ExecutionPolicy Bypass -File start.ps1')
    expect(scriptCommandFor('app.jar').command).toBe('java -jar app.jar')
    expect(scriptCommandFor('start.sh').command).toBe('bash start.sh')
  })

  it('路径含空格时加引号', () => {
    expect(scriptCommandFor('C:\\my tools\\start.bat').command).toBe('"C:\\my tools\\start.bat"')
    expect(scriptCommandFor('C:\\my tools\\app.jar').command).toBe('java -jar "C:\\my tools\\app.jar"')
  })

  it('命令名取文件名去扩展名', () => {
    expect(scriptCommandFor('bin\\start-ruoyi.bat').name).toBe('start-ruoyi')
    expect(scriptCommandFor('app.jar').name).toBe('app')
    expect(scriptCommandFor('noext').name).toBe('noext')
  })
})

describe('scriptPathFor', () => {
  it('项目内的文件记相对路径', () => {
    expect(scriptPathFor('E:\\proj\\start-ruoyi.bat', 'E:\\proj')).toBe('start-ruoyi.bat')
    expect(scriptPathFor('E:\\proj\\bin\\start.bat', 'E:\\proj\\')).toBe('bin\\start.bat')
  })

  it('项目外的文件保留绝对路径', () => {
    expect(scriptPathFor('D:\\tools\\start.bat', 'E:\\proj')).toBe('D:\\tools\\start.bat')
  })

  it('正斜杠与大小写都能对上', () => {
    expect(scriptPathFor('e:/proj/bin/start.bat', 'E:\\proj')).toBe('bin\\start.bat')
  })
})
