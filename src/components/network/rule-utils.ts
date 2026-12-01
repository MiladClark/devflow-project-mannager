import { formatDuration, formatLimit, formatSize } from '../../lib/net-format'
import type { NetAdapter, NetAppUsage, NetRule, RuleAction, RuleTrigger } from '../../shared/network'

export type TriggerType = RuleTrigger['type']
export type ActionType = RuleAction['type']

export const TRIGGER_LABEL: Record<TriggerType, string> = {
  always: 'Always',
  schedule: 'Time of day',
  appActivity: 'App activity',
  processRunning: 'A program is running',
  adapterState: 'Connection state',
  dataUsage: 'Data usage',
}

export const ACTION_LABEL: Record<ActionType, string> = {
  route: 'Use connection',
  limit: 'Limit speed',
  block: 'Block internet',
  allow: 'Allow internet',
}

export const DAY_SHORT = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat']
/** Monday-first display order (0 = Sunday in the data). */
export const DAY_ORDER = [1, 2, 3, 4, 5, 6, 0]

export function blankTrigger(type: TriggerType, adapters: NetAdapter[]): RuleTrigger {
  switch (type) {
    case 'always':
      return { type }
    case 'schedule':
      return { type, days: [1, 2, 3, 4, 5], from: '09:00', to: '17:00' }
    case 'appActivity':
      return { type, metric: 'down', op: 'above', rate: 2_000_000, forSecs: 5 }
    case 'processRunning':
      return { type, exe: '' }
    case 'adapterState':
      return { type, adapterId: primaryAdapter(adapters)?.id ?? adapters[0]?.id ?? '', state: 'no-internet' }
    case 'dataUsage':
      return { type, scope: 'app', adapterId: null, period: 'day', overBytes: 2e9 }
  }
}

export function blankAction(type: ActionType, adapters: NetAdapter[]): RuleAction {
  switch (type) {
    case 'route':
      return { type, adapterId: fastestAdapter(adapters)?.id ?? adapters[0]?.id ?? '' }
    case 'limit':
      return { type, down: 1_000_000, up: null }
    case 'block':
      return { type }
    case 'allow':
      return { type }
  }
}

export function blankRule(adapters: NetAdapter[]): NetRule {
  return {
    id: '',
    name: '',
    enabled: true,
    appIds: [],
    triggers: [blankTrigger('appActivity', adapters)],
    match: 'all',
    actions: [blankAction('route', adapters)],
    releaseAfterSecs: 30,
    priority: 0,
    createdAt: Date.now(),
  }
}

export function primaryAdapter(adapters: NetAdapter[]): NetAdapter | undefined {
  return adapters.find((a) => a.isDefaultRoute) ?? adapters.find((a) => a.status === 'up')
}

/** fastest = highest link speed among connected adapters (wired wins ties). */
export function fastestAdapter(adapters: NetAdapter[]): NetAdapter | undefined {
  const up = adapters.filter((a) => a.status === 'up' && a.kind !== 'loopback')
  return [...up].sort(
    (a, b) => (b.linkSpeedBps ?? 0) - (a.linkSpeedBps ?? 0) || Number(b.kind === 'ethernet') - Number(a.kind === 'ethernet'),
  )[0]
}

export function backupAdapter(adapters: NetAdapter[]): NetAdapter | undefined {
  const primary = primaryAdapter(adapters)
  return (
    adapters.find((a) => a.id !== primary?.id && a.kind === 'cellular' && a.enabled) ??
    adapters.find((a) => a.id !== primary?.id && a.enabled && a.kind !== 'loopback')
  )
}

// ---------- plain-language descriptions ----------

function adapterName(id: string | null | undefined, adapters: NetAdapter[]): string {
  if (!id) return 'a connection'
  return adapters.find((a) => a.id === id)?.alias ?? 'a missing connection'
}

function fmtDays(days: number[]): string {
  const set = new Set(days)
  if (set.size === 7) return 'every day'
  if (set.size === 5 && [1, 2, 3, 4, 5].every((d) => set.has(d))) return 'on weekdays'
  if (set.size === 2 && set.has(0) && set.has(6)) return 'on weekends'
  return 'on ' + DAY_ORDER.filter((d) => set.has(d)).map((d) => DAY_SHORT[d]).join(', ')
}

export function appLabel(id: string, apps: NetAppUsage[]): string {
  const a = apps.find((x) => x.id === id)
  if (a) return a.name
  const file = id.split('\\').pop() ?? id
  return file.replace(/\.exe$/i, '')
}

export function describeTrigger(t: RuleTrigger, adapters: NetAdapter[], subject: string): string {
  switch (t.type) {
    case 'always':
      return 'always'
    case 'schedule':
      return `${fmtDays(t.days)} ${t.from}–${t.to}`
    case 'appActivity': {
      const what = t.metric === 'down' ? 'download' : t.metric === 'up' ? 'upload' : 'traffic'
      return `${subject} ${what} is ${t.op} ${formatLimit(t.rate)} for ${t.forSecs} s`
    }
    case 'processRunning':
      return `${t.exe || 'a program'} is running`
    case 'adapterState': {
      const state = t.state === 'down' ? 'goes down' : t.state === 'up' ? 'is connected' : 'has no internet'
      return `${adapterName(t.adapterId, adapters)} ${state}`
    }
    case 'dataUsage': {
      const who = t.scope === 'adapter' ? adapterName(t.adapterId, adapters) : subject
      return `${who} used over ${formatSize(t.overBytes)} ${t.period === 'day' ? 'today' : 'this month'}`
    }
  }
}

export function describeAction(a: RuleAction, adapters: NetAdapter[]): string {
  switch (a.type) {
    case 'route':
      return `use ${adapterName(a.adapterId, adapters)}`
    case 'limit': {
      if (a.down == null && a.up == null) return 'lift speed limits'
      const parts: string[] = []
      if (a.down !== undefined) parts.push(a.down == null ? 'unlimited ↓' : `↓ ${formatLimit(a.down)}`)
      if (a.up !== undefined) parts.push(a.up == null ? 'unlimited ↑' : `↑ ${formatLimit(a.up)}`)
      return `limit to ${parts.join(', ')}`
    }
    case 'block':
      return 'block internet access'
    case 'allow':
      return 'allow internet access'
  }
}

export function ruleSubject(rule: Pick<NetRule, 'appIds'>, apps: NetAppUsage[]): string {
  if (!rule.appIds.length) return 'any app'
  if (rule.appIds.length === 1) return appLabel(rule.appIds[0], apps)
  if (rule.appIds.length === 2) return `${appLabel(rule.appIds[0], apps)} or ${appLabel(rule.appIds[1], apps)}`
  return `${appLabel(rule.appIds[0], apps)} +${rule.appIds.length - 1}`
}

export function describeRule(rule: NetRule, adapters: NetAdapter[], apps: NetAppUsage[]) {
  const subject = ruleSubject(rule, apps)
  const joiner = rule.match === 'all' ? ' and ' : ' or '
  const when = rule.triggers.map((t) => describeTrigger(t, adapters, subject)).join(joiner) || 'never'
  const then = rule.actions.map((a) => describeAction(a, adapters)).join(', then ') || 'do nothing'
  const scope = rule.appIds.length ? (rule.appIds.length === 1 ? appLabel(rule.appIds[0], apps) : `${rule.appIds.length} apps`) : 'all apps'
  return {
    // keep file names like "cs2.exe" as typed
    when: rule.triggers[0]?.type === 'processRunning' ? when : when.charAt(0).toUpperCase() + when.slice(1),
    then,
    scope,
    release: rule.releaseAfterSecs > 0 ? `stays on ${formatDuration(rule.releaseAfterSecs)} after` : 'releases immediately',
  }
}

// ---------- validation ----------

export interface RuleIssue {
  /** 'name' | 'triggers' | 'trigger:<i>' | 'actions' | 'action:<i>' | 'apps' | 'release' */
  field: string
  message: string
  /** warnings don't block saving */
  warning?: boolean
}

const TIME_RE = /^([01]\d|2[0-3]):[0-5]\d$/

/** Capability gaps (basic mode) are shown inline by the editors, so they aren't issues here. */
export function validateRule(rule: NetRule, adapters: NetAdapter[]): RuleIssue[] {
  const issues: RuleIssue[] = []
  if (!rule.name.trim()) issues.push({ field: 'name', message: 'Give the rule a name.' })
  if (!rule.triggers.length) issues.push({ field: 'triggers', message: 'Add at least one condition.' })
  if (!rule.actions.length) issues.push({ field: 'actions', message: 'Add at least one action.' })

  rule.triggers.forEach((t, i) => {
    const f = `trigger:${i}`
    switch (t.type) {
      case 'schedule':
        if (!t.days.length) issues.push({ field: f, message: 'Pick at least one day.' })
        if (!TIME_RE.test(t.from) || !TIME_RE.test(t.to)) issues.push({ field: f, message: 'Enter a valid start and end time.' })
        else if (t.from === t.to) issues.push({ field: f, message: 'Start and end time are the same.' })
        break
      case 'appActivity':
        if (!(t.rate > 0)) issues.push({ field: f, message: 'The rate must be greater than zero.' })
        if (!(t.forSecs >= 1) || t.forSecs > 3600) issues.push({ field: f, message: 'Duration must be between 1 s and 1 h.' })
        break
      case 'processRunning':
        if (!t.exe.trim()) issues.push({ field: f, message: 'Enter the program’s file name, e.g. cs2.exe.' })
        else if (!/\.exe$/i.test(t.exe.trim())) issues.push({ field: f, message: 'Program names usually end in .exe.', warning: true })
        break
      case 'adapterState':
        if (!adapters.some((a) => a.id === t.adapterId)) issues.push({ field: f, message: 'Choose a connection.' })
        break
      case 'dataUsage':
        if (!(t.overBytes > 0)) issues.push({ field: f, message: 'The data amount must be greater than zero.' })
        if (t.scope === 'adapter' && !adapters.some((a) => a.id === t.adapterId)) issues.push({ field: f, message: 'Choose a connection.' })
        break
    }
  })

  let hasBlock = false
  let hasAllow = false
  rule.actions.forEach((a, i) => {
    const f = `action:${i}`
    if (a.type === 'route') {
      if (!adapters.some((x) => x.id === a.adapterId)) issues.push({ field: f, message: 'Choose a connection to use.' })
    }
    if (a.type === 'limit') {
      if (a.down === undefined && a.up === undefined) issues.push({ field: f, message: 'Set a download or upload limit.' })
      if ((a.down != null && a.down < 1000) || (a.up != null && a.up < 1000)) issues.push({ field: f, message: 'Limits must be at least 1 KB/s.' })
    }
    if (a.type === 'block') hasBlock = true
    if (a.type === 'allow') hasAllow = true
  })
  if (hasBlock && hasAllow) issues.push({ field: 'actions', message: 'A rule can’t both block and allow internet access.' })
  const types = rule.actions.map((a) => a.type)
  if (new Set(types).size !== types.length) issues.push({ field: 'actions', message: 'Each kind of action can only be used once.' })
  if (hasBlock && types.some((t) => t === 'route' || t === 'limit'))
    issues.push({ field: 'actions', message: 'Blocked apps have no traffic — the other actions won’t have any effect.', warning: true })

  if (!(rule.releaseAfterSecs >= 0) || rule.releaseAfterSecs > 86_400)
    issues.push({ field: 'release', message: 'Release time must be between 0 s and 24 h.' })
  return issues
}

// ---------- templates ----------

export interface RuleTemplate {
  id: string
  title: string
  description: string
  icon: 'download' | 'gamepad' | 'lifebuoy' | 'moon' | 'gauge'
  build: (adapters: NetAdapter[], apps: NetAppUsage[]) => NetRule
}

function findApps(apps: NetAppUsage[], exes: string[]): string[] {
  const wanted = exes.map((e) => e.toLowerCase())
  return apps.filter((a) => wanted.includes(a.exe.toLowerCase())).map((a) => a.id)
}

const LAUNCHERS = ['steam.exe', 'epicgameslauncher.exe', 'battle.net.exe', 'eadesktop.exe', 'galaxyclient.exe']
const BACKGROUND = ['onedrive.exe', 'svchost.exe', 'qbittorrent.exe', 'dropbox.exe', 'steam.exe', 'epicgameslauncher.exe', 'spotify.exe']

export const RULE_TEMPLATES: RuleTemplate[] = [
  {
    id: 'download-mode',
    title: 'Download mode for game launchers',
    description: 'When Steam or Epic pulls a big update, move it to your fastest connection — then let it go a minute later.',
    icon: 'download',
    build: (adapters, apps) => ({
      ...blankRule(adapters),
      name: 'Download mode for game launchers',
      appIds: findApps(apps, LAUNCHERS),
      triggers: [{ type: 'appActivity', metric: 'down', op: 'above', rate: 2_000_000, forSecs: 5 }],
      actions: [{ type: 'route', adapterId: fastestAdapter(adapters)?.id ?? '' }],
      releaseAfterSecs: 60,
    }),
  },
  {
    id: 'gaming-priority',
    title: 'Gaming priority',
    description: 'While a game is running, cap launchers, updaters and sync apps at 1 MB/s so your ping stays clean.',
    icon: 'gamepad',
    build: (adapters, apps) => ({
      ...blankRule(adapters),
      name: 'Gaming priority',
      appIds: findApps(apps, BACKGROUND),
      triggers: [{ type: 'processRunning', exe: 'cs2.exe' }],
      actions: [{ type: 'limit', down: 1_000_000 }],
      releaseAfterSecs: 30,
    }),
  },
  {
    id: 'failover',
    title: 'Failover',
    description: 'If your main connection loses internet, move every app to the backup connection until it’s back.',
    icon: 'lifebuoy',
    build: (adapters) => ({
      ...blankRule(adapters),
      name: 'Failover to backup connection',
      appIds: [],
      triggers: [{ type: 'adapterState', adapterId: primaryAdapter(adapters)?.id ?? '', state: 'no-internet' }],
      actions: [{ type: 'route', adapterId: backupAdapter(adapters)?.id ?? '' }],
      releaseAfterSecs: 30,
    }),
  },
  {
    id: 'night-downloads',
    title: 'Night downloads',
    description: 'From 01:00 to 07:00, remove speed caps and send big downloaders over the fast connection.',
    icon: 'moon',
    build: (adapters, apps) => ({
      ...blankRule(adapters),
      name: 'Night downloads',
      appIds: findApps(apps, [...LAUNCHERS, 'qbittorrent.exe', 'svchost.exe']),
      triggers: [{ type: 'schedule', days: [0, 1, 2, 3, 4, 5, 6], from: '01:00', to: '07:00' }],
      actions: [
        { type: 'route', adapterId: fastestAdapter(adapters)?.id ?? '' },
        { type: 'limit', down: null, up: null },
      ],
      releaseAfterSecs: 0,
    }),
  },
  {
    id: 'data-saver',
    title: 'Data saver',
    description: 'Once cellular has used 2 GB today, block background apps so your mobile plan lasts.',
    icon: 'gauge',
    build: (adapters, apps) => {
      const cell = adapters.find((a) => a.kind === 'cellular') ?? backupAdapter(adapters)
      return {
        ...blankRule(adapters),
        name: 'Data saver on cellular',
        appIds: findApps(apps, BACKGROUND),
        triggers: [{ type: 'dataUsage', scope: 'adapter', adapterId: cell?.id ?? '', period: 'day', overBytes: 2e9 }],
        actions: [{ type: 'block' }],
        releaseAfterSecs: 0,
      }
    },
  },
]
