import { describe, expect, it } from 'vitest'
import { dirOf, formatConnections, formatUptime, sanitizeEnvHomeServices, serviceStartCommand, serviceStopCommand } from './environment'

describe('sanitizeEnvHomeServices', () => {
  it('只认 mysql / redis，去重并按声明顺序排', () => {
    expect(sanitizeEnvHomeServices(['redis', 'mysql', 'redis'])).toEqual(['mysql', 'redis'])
    expect(sanitizeEnvHomeServices(['mysql', 'node', 1, null])).toEqual(['mysql'])
  })

  it('不是数组 / 空清单时一个都不固定', () => {
    expect(sanitizeEnvHomeServices(undefined)).toEqual([])
    expect(sanitizeEnvHomeServices('mysql')).toEqual([])
    expect(sanitizeEnvHomeServices([])).toEqual([])
  })
})

describe('serviceStartCommand', () => {
  it('mySQL 有配置文件时走 --defaults-file，工作目录跟着安装目录', () => {
    const command = serviceStartCommand({
      id: 'mysql',
      port: 3306,
      executable: 'E:\\dev-tools\\mysql\\bin\\mysqld.exe',
      configPath: 'E:\\dev-tools\\mysql\\my.ini',
      dataDir: 'E:\\dev-tools\\mysql\\data',
      workDir: 'E:\\dev-tools\\mysql',
    })

    expect(command).toEqual({
      program: 'E:\\dev-tools\\mysql\\bin\\mysqld.exe',
      args: ['--defaults-file=E:\\dev-tools\\mysql\\my.ini'],
      cwd: 'E:\\dev-tools\\mysql',
    })
  })

  it('mySQL 没有配置时退回数据目录 + 端口', () => {
    const command = serviceStartCommand({
      id: 'mysql',
      port: 3307,
      executable: 'C:\\MySQL\\bin\\mysqld.exe',
      dataDir: 'C:\\MySQL\\data',
    })

    expect(command?.args).toEqual(['--datadir=C:\\MySQL\\data', '--port=3307'])
  })

  it('mySQL 两样都没有就不构造命令', () => {
    expect(serviceStartCommand({
      id: 'mysql',
      port: 3306,
      executable: 'C:\\MySQL\\bin\\mysqld.exe',
    })).toBeNull()
  })

  it('redis 有配置文件时直接读配置，cwd 决定 dir ./ 落在哪', () => {
    const command = serviceStartCommand({
      id: 'redis',
      port: 6379,
      executable: 'E:\\dev-tools\\redis\\redis-server.exe',
      configPath: 'E:\\dev-tools\\redis\\redis.windows.conf',
      workDir: 'E:\\dev-tools\\redis',
    })

    expect(command).toEqual({
      program: 'E:\\dev-tools\\redis\\redis-server.exe',
      args: ['E:\\dev-tools\\redis\\redis.windows.conf'],
      cwd: 'E:\\dev-tools\\redis',
    })
  })

  it('redis 没有配置时只监听本机、数据落程序目录', () => {
    const command = serviceStartCommand({
      id: 'redis',
      port: 6380,
      executable: 'C:\\Redis\\redis-server.exe',
    })

    expect(command?.args).toEqual([
      '--port',
      '6380',
      '--bind',
      '127.0.0.1',
      '--dir',
      'C:\\Redis',
      '--save',
      '900',
      '1',
      '--save',
      '300',
      '10',
    ])
  })

  it('没有可执行文件时一律不构造', () => {
    expect(serviceStartCommand({
      id: 'redis',
      port: 6379,
      executable: null,
    })).toBeNull()
  })

  it('不认识的 id 不猜命令', () => {
    expect(serviceStartCommand({
      id: 'postgres',
      port: 5432,
      executable: 'C:\\PostgreSQL\\bin\\postgres.exe',
    })).toBeNull()
  })
})

describe('serviceStopCommand', () => {
  it('mySQL 用同目录的 mysqladmin，路径带引号', () => {
    expect(serviceStopCommand({
      id: 'mysql',
      port: 3306,
      executable: 'C:\\Program Files\\MySQL\\bin\\mysqld.exe',
    })).toBe('"C:\\Program Files\\MySQL\\bin\\mysqladmin.exe" --protocol=tcp --connect-timeout=3 -h 127.0.0.1 -P 3306 shutdown')
  })

  it('redis 用同目录的 redis-cli', () => {
    expect(serviceStopCommand({
      id: 'redis',
      port: 6379,
      executable: 'E:\\dev-tools\\redis\\redis-server.exe',
    })).toBe('"E:\\dev-tools\\redis\\redis-cli.exe" -h 127.0.0.1 -p 6379 shutdown')
  })

  it('没有可执行文件时返回 null，调用方走端口兜底', () => {
    expect(serviceStopCommand({
      id: 'redis',
      port: 6379,
      executable: null,
    })).toBeNull()
  })
})

describe('展示口径', () => {
  it('运行时长按分钟 / 小时 / 天进位', () => {
    expect(formatUptime(null)).toBe('—')
    expect(formatUptime(0)).toBe('0 秒')
    expect(formatUptime(59)).toBe('59 秒')
    expect(formatUptime(60)).toBe('1 分钟')
    // 整点 / 整天不带余数（rest > 0 / restHours > 0 的假分支）也要钉住
    expect(formatUptime(3600)).toBe('1 小时')
    expect(formatUptime(2 * 3600)).toBe('2 小时')
    expect(formatUptime(86400)).toBe('1 天')
    expect(formatUptime(2 * 3600 + 18 * 60)).toBe('2 小时 18 分')
    expect(formatUptime(24 * 3600 + 3 * 3600)).toBe('1 天 3 小时')
  })

  it('连接数 0 照常显示，没取到才是横线', () => {
    expect(formatConnections(0)).toBe('0')
    expect(formatConnections(3)).toBe('3')
    expect(formatConnections(null)).toBe('—')
  })

  it('目录换算保留盘符根', () => {
    expect(dirOf('E:\\dev-tools\\redis\\redis-server.exe')).toBe('E:\\dev-tools\\redis')
    expect(dirOf('C:\\redis-server.exe')).toBe('C:\\')
    expect(dirOf('redis-server.exe')).toBe('')
  })
})
