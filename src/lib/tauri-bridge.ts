/**
 * Tauri bridge — installs `window.api` (the same surface the Electron preload
 * exposed) on top of the Rust backend. Every call goes through ONE command,
 * `ipc_invoke(channel, args)`, which dispatches to the Rust handler registry
 * (crates/core/src/registry.rs). Events arrive as Tauri events named after
 * the channel with the positional args array as payload.
 *
 * `lib/ipc.ts` imports `tauriApi` from here directly; don't make it depend on
 * import order in main.tsx (bundle chunking does not preserve it).
 */
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'

type Cb = (...args: any[]) => void

const inv = (channel: string, args: unknown[] = []) => invoke('ipc_invoke', { channel, args })
const snd = (channel: string, args: unknown[] = []) => {
  void invoke('ipc_send', { channel, args })
}
const lis = (channel: string) => (cb: Cb) => {
  let off: (() => void) | null = null
  let dead = false
  void listen<unknown>(channel, (e) => {
    const p = e.payload
    cb(...(Array.isArray(p) ? p : [p]))
  }).then((u) => {
    if (dead) u()
    else off = u
  })
  return () => {
    dead = true
    off?.()
  }
}

/**
 * Electron's structured clone kept `{ key: undefined }`, and the renderer
 * relies on that to CLEAR optional project fields (e.g. preferredPort). JSON
 * drops undefined keys, so send them as null — the Rust store treats a null
 * patch value as "remove this field".
 */
function clearable(patch: unknown): unknown {
  if (!patch || typeof patch !== 'object' || Array.isArray(patch)) return patch
  const out: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(patch as Record<string, unknown>)) out[k] = v === undefined ? null : v
  return out
}

const api = {
  // projects
  listProjects: () => inv('projects:list', []),
  importProject: () => inv('projects:import', []),
  removeProject: (id: string) => inv('projects:remove', [id]),
  updateProject: (id: string, patch: unknown) => inv('projects:update', [id, clearable(patch)]),
  projectsInspect: (id: string, runCommand?: string) => inv('projects:inspect', [id, runCommand ?? null]),
  projectsRedetect: (id: string, syncDefaults?: boolean) => inv('projects:redetect', [id, !!syncDefaults]),
  projectsNodeEnv: (refresh?: boolean) => inv('projects:nodeEnv', [!!refresh]),
  runnerPreviewCommand: (id: string, patch?: unknown) => inv('runner:previewCommand', [id, patch ?? null]),
  runnerSendInput: (id: string, data: string) => inv('runner:sendInput', [id, data]),
  openFolder: (id: string) => inv('projects:openFolder', [id]),
  openOutput: (id: string) => inv('projects:openOutput', [id]),
  openInEditor: (id: string, editor?: string) => inv('projects:openInEditor', [id, editor]),
  detectEditors: () => inv('projects:detectEditors', []),
  scanProjects: () => inv('projects:scan', []),
  importManyProjects: (paths: string[]) => inv('projects:importMany', [paths]),
  // runner
  startProject: (id: string) => inv('runner:start', [id]),
  stopProject: (id: string) => inv('runner:stop', [id]),
  restartProject: (id: string) => inv('runner:restart', [id]),
  buildProject: (id: string) => inv('runner:build', [id]),
  installDeps: (id: string) => inv('runner:installDeps', [id]),
  runScript: (id: string, script: string) => inv('runner:runScript', [id, script]),
  listScripts: (id: string) => inv('runner:listScripts', [id]),
  startManyProjects: (ids: string[]) => inv('runner:startMany', [ids]),
  stopManyProjects: (ids: string[]) => inv('runner:stopMany', [ids]),
  stopAllProjects: () => inv('runner:stopAll', []),
  getRuntime: () => inv('runner:getRuntime', []),
  getLogs: (id: string) => inv('runner:getLogs', [id]),
  clearLogs: (id: string) => inv('runner:clearLogs', [id]),
  // scaffold
  createProject: (opts: unknown) => inv('scaffold:create', [opts]),
  cancelProjectCreation: () => inv('scaffold:cancel', []),
  sendProjectCreationInput: (data: string) => inv('scaffold:input', [data]),
  // ports / settings / activity
  checkPort: (port: number, excludeProjectId?: string) => inv('ports:check', [port, excludeProjectId]),
  getPortOwner: (port: number) => inv('ports:owner', [port]),
  getPortStatus: () => inv('ports:status', []),
  takeoverPort: (port: number, opts?: { skipConfirm?: boolean }) => inv('ports:takeover', [port, opts]),
  exportBackup: (opts: unknown) => inv('backup:export', [opts]),
  importBackup: (opts: unknown) => inv('backup:import', [opts]),
  // env files
  listEnvFiles: (projectId: string) => inv('env:listFiles', [projectId]),
  readEnvFile: (projectId: string, fileName: string) => inv('env:read', [projectId, fileName]),
  writeEnvFile: (projectId: string, fileName: string, lines: unknown) => inv('env:write', [projectId, fileName, lines]),
  // git
  gitStatus: (projectId: string, opts?: unknown) => inv('git:status', [projectId, opts]),
  gitStatusAll: () => inv('git:statusAll', []),
  gitInit: (projectId: string) => inv('git:init', [projectId]),
  gitStage: (projectId: string, paths: unknown) => inv('git:stage', [projectId, paths]),
  gitUnstage: (projectId: string, paths: unknown) => inv('git:unstage', [projectId, paths]),
  gitCommit: (projectId: string, message: string) => inv('git:commit', [projectId, message]),
  gitPull: (projectId: string) => inv('git:pull', [projectId]),
  gitPush: (projectId: string) => inv('git:push', [projectId]),
  gitFetch: (projectId: string) => inv('git:fetch', [projectId]),
  gitAddRemote: (projectId: string, url: string) => inv('git:addRemote', [projectId, url]),
  // git workspace (branches, history, diffs, stashes, tags, remotes, config)
  gitBranches: (projectId: string) => inv('git:branches', [projectId]),
  gitLog: (projectId: string, opts?: unknown) => inv('git:log', [projectId, opts]),
  gitCommitDetail: (projectId: string, rev: string) => inv('git:commit', [projectId, rev]),
  gitDiff: (projectId: string, req: unknown, opts?: unknown) => inv('git:diff', [projectId, req, opts]),
  gitCompare: (projectId: string, base: string, head: string) => inv('git:compare', [projectId, base, head]),
  gitStashes: (projectId: string) => inv('git:stashes', [projectId]),
  gitStashFiles: (projectId: string, index: number) => inv('git:stashFiles', [projectId, index]),
  gitTags: (projectId: string) => inv('git:tags', [projectId]),
  gitRemotes: (projectId: string) => inv('git:remotes', [projectId]),
  gitConfig: (projectId: string) => inv('git:config', [projectId]),
  gitReadIgnore: (projectId: string) => inv('git:readIgnore', [projectId]),
  gitWriteIgnore: (projectId: string, content: string) => inv('git:writeIgnore', [projectId, content]),
  gitOp: (projectId: string, op: unknown) => inv('git:op', [projectId, op]),
  // GitHub through the gh CLI
  ghStatus: (projectId: string, remote?: string) => inv('gh:status', [projectId, remote]),
  ghRepo: (projectId: string, remote?: string) => inv('gh:repo', [projectId, remote]),
  ghRepoMeta: (projectId: string, remote?: string) => inv('gh:repoMeta', [projectId, remote]),
  ghPrs: (projectId: string, opts?: unknown) => inv('gh:prs', [projectId, opts]),
  ghPr: (projectId: string, number: number, remote?: string) => inv('gh:pr', [projectId, number, remote]),
  ghPrDiff: (projectId: string, number: number, remote?: string) => inv('gh:prDiff', [projectId, number, remote]),
  ghRuns: (projectId: string, opts?: unknown) => inv('gh:runs', [projectId, opts]),
  ghIssues: (projectId: string, opts?: unknown) => inv('gh:issues', [projectId, opts]),
  ghOp: (projectId: string, op: unknown, remote?: string) => inv('gh:op', [projectId, op, remote]),
  // health
  healthScan: (projectId: string) => inv('health:scan', [projectId]),
  healthGet: (projectId: string) => inv('health:get', [projectId]),
  healthSummaries: () => inv('health:summaries', []),
  healthUpdatePackages: (projectId: string, opts: unknown) => inv('health:updatePackages', [projectId, opts]),
  healthAuditFix: (projectId: string, opts?: unknown) => inv('health:auditFix', [projectId, opts ?? {}]),
  healthInstallNode: (projectId: string, version: string, manager?: string) => inv('health:installNode', [projectId, version, manager ?? null]),
  onHealthStatus: lis('health:status'),
  onHealthResult: lis('health:result'),
  onHealthSummaries: lis('health:summaries'),
  onHealthActionLog: lis('health:actionLog'),
  onHealthActionState: lis('health:actionState'),
  // terminal
  termCreate: (opts: unknown) => inv('term:create', [opts]),
  termWrite: (sessionId: string, data: string) => snd('term:write', [sessionId, data]),
  termResize: (sessionId: string, cols: number, rows: number) => inv('term:resize', [sessionId, cols, rows]),
  termDispose: (sessionId: string) => inv('term:dispose', [sessionId]),
  termList: (projectId?: string) => inv('term:list', [projectId]),
  termGetBuffer: (sessionId: string) => inv('term:getBuffer', [sessionId]),
  termShells: () => inv('term:shells', []),
  onTermData: lis('term:data'),
  onTermExit: lis('term:exit'),
  getActivity: () => inv('activity:list', []),
  getSettings: () => inv('settings:get', []),
  updateSettings: (patch: unknown) => inv('settings:update', [patch]),
  // docker
  dockerStatus: () => inv('docker:status', []),
  dockerContainers: () => inv('docker:containers', []),
  dockerListDatabases: (container: unknown) => inv('docker:listDatabases', [container]),
  dockerCreateDatabase: (container: unknown, name: string) => inv('docker:createDatabase', [container, name]),
  dockerContainerAction: (id: string, action: string) => inv('docker:containerAction', [id, action]),
  dockerCreateContainer: (opts: unknown) => inv('docker:createContainer', [opts]),
  dockerLaunch: () => inv('docker:launch', []),
  // compose
  composeDetect: (projectId: string) => inv('compose:detect', [projectId]),
  composePs: (projectId: string) => inv('compose:ps', [projectId]),
  composeUp: (projectId: string) => inv('compose:up', [projectId]),
  composeDown: (projectId: string) => inv('compose:down', [projectId]),
  composeRestart: (projectId: string, service?: string) => inv('compose:restart', [projectId, service]),
  composeLogs: (projectId: string, service?: string) => inv('compose:logs', [projectId, service]),
  onComposeLog: lis('compose:log'),
  // proxy
  proxyStatus: () => inv('proxy:status', []),
  proxySetup: () => inv('proxy:setup', []),
  proxyDomain: (projectId: string) => inv('proxy:domain', [projectId]),
  proxyValidateSlug: (slug: string, excludeProjectId?: string) => inv('proxy:validateSlug', [slug, excludeProjectId]),
  // connections
  listConnections: () => inv('connections:list', []),
  saveConnection: (conn: unknown) => inv('connections:save', [conn]),
  removeConnection: (id: string) => inv('connections:remove', [id]),
  testConnection: (conn: unknown) => inv('connections:test', [conn]),
  applyConnection: (conn: unknown) => inv('connections:apply', [conn]),
  // tools & local db services
  detectTools: () => inv('tools:detect', []),
  installTool: (toolId: string, options?: unknown) => inv('tools:install', [toolId, options]),
  uninstallTool: (toolId: string) => inv('tools:uninstall', [toolId]),
  cancelInstallTool: (toolId: string) => inv('tools:cancelInstall', [toolId]),
  getInstallStates: () => inv('tools:installStates', []),
  onToolInstallLog: lis('tools:installLog'),
  onToolInstallState: lis('tools:installState'),
  listDbServices: () => inv('services:list', []),
  dbServiceAction: (name: string, action: string) => inv('services:action', [name, action]),
  // licensing & updates (DevTune website)
  getLicenseState: () => inv('license:state', []),
  activateLicense: (opts: unknown) => inv('license:activate', [opts]),
  refreshLicense: () => inv('license:refresh', []),
  clearLicense: () => inv('license:clear', []),
  setLicenseServerUrl: (url: string) => inv('license:setServerUrl', [url]),
  startAuth: () => inv('auth:start', []),
  enterGuestMode: () => inv('auth:guest', []),
  exitGuestMode: () => inv('auth:exitGuest', []),
  signOutAuth: () => inv('auth:signOut', []),
  getAuthStatus: () => inv('auth:status', []),
  pollLicense: () => inv('license:poll', []),
  checkUpdates: () => inv('updates:check', []),
  fetchPendingUpdate: () => inv('updates:fetch', []),
  getPendingUpdate: () => inv('updates:pending', []),
  startUpdate: (version?: string, required?: boolean) => inv('updates:start', [version, required]),
  pauseUpdate: () => inv('updates:pause', []),
  resumeUpdate: () => inv('updates:resume', []),
  installUpdate: () => inv('updates:install', []),
  cancelUpdate: () => inv('updates:cancel', []),
  onUpdateAvailable: lis('updates:available'),
  onUpdateProgress: lis('updates:progress'),
  onLicenseChanged: lis('license:changed'),
  // system
  openExternal: (url: string) => inv('system:openExternal', [url]),
  pickFolder: (title?: string) => inv('system:pickFolder', [title]),
  getDevProcesses: () => inv('system:devProcesses', []),
  killDevProcess: (pid: number) => inv('system:killProcess', [pid]),
  // window chrome (frameless title bar)
  frameless: true,
  windowMinimize: () => inv('window:minimize', []),
  windowToggleMaximize: () => inv('window:toggleMaximize', []),
  windowIsMaximized: () => inv('window:isMaximized', []),
  windowClose: () => inv('window:close', []),
  onWindowMaximized: lis('window:maximized'),
  // build & setup
  buildDetect: (dir: string) => inv('build:detect', [dir]),
  buildGetConfig: (projectPath: string) => inv('build:getConfig', [projectPath]),
  buildSaveConfig: (config: unknown) => inv('build:saveConfig', [config]),
  buildResetConfig: (projectPath: string) => inv('build:resetConfig', [projectPath]),
  buildComputeExclusions: (dir: string) => inv('build:computeExclusions', [dir]),
  buildPreflight: (config: unknown) => inv('build:preflight', [config]),
  buildStart: (config: unknown) => inv('build:start', [config]),
  buildCancel: (buildId: string) => inv('build:cancel', [buildId]),
  buildRetryStage: (buildId: string, stageId?: string) => inv('build:retryStage', [buildId, stageId]),
  buildGetState: (buildId: string) => inv('build:getState', [buildId]),
  buildOpenOutput: (dir: string) => inv('build:openOutput', [dir]),
  buildCopySummary: (text: string) => inv('build:copySummary', [text]),
  buildRecentPaths: () => inv('build:recentPaths', []),
  buildEligibility: (projectPath: string) => inv('build:eligibility', [projectPath]),
  buildEligibilityMany: (projectPaths: string[]) => inv('build:eligibilityMany', [projectPaths]),
  onBuildLog: lis('build:log'),
  onBuildStage: lis('build:stage'),
  onBuildState: lis('build:state'),
  // events
  onProjectsChanged: lis('projects:changed'),
  onRunnerStatus: lis('runner:status'),
  onRunnerLog: lis('runner:log'),
  onSystemStats: lis('system:stats'),
  onActivity: lis('activity:event'),
  onScaffoldLog: lis('scaffold:log'),
  onDockerLog: lis('docker:log'),
  onNavigate: lis('app:navigate'),
  onConnectionsChanged: lis('connections:changed'),

  // network control
  netStatus: () => inv('net:status'),
  netInstallService: () => inv('net:installService'),
  netUninstallService: () => inv('net:uninstallService'),
  netStartService: () => inv('net:startService'),
  netAdapters: () => inv('net:adapters'),
  netSetAdapterEnabled: (id: string, enabled: boolean) => inv('net:setAdapterEnabled', [id, enabled]),
  netSetPrimaryAdapter: (id: string | null) => inv('net:setPrimaryAdapter', [id]),
  netTestAdapter: (id: string) => inv('net:testAdapter', [id]),
  netApps: () => inv('net:apps'),
  netAppIcon: (path: string) => inv('net:appIcon', [path]),
  netPolicies: () => inv('net:policies'),
  netSetPolicy: (policy: unknown) => inv('net:setPolicy', [policy]),
  netClearPolicy: (appId: string) => inv('net:clearPolicy', [appId]),
  netRules: () => inv('net:rules'),
  netSaveRule: (rule: unknown) => inv('net:saveRule', [rule]),
  netDeleteRule: (id: string) => inv('net:deleteRule', [id]),
  netReorderRules: (ids: string[]) => inv('net:reorderRules', [ids]),
  netSettings: () => inv('net:settings'),
  netUpdateSettings: (patch: unknown) => inv('net:updateSettings', [patch]),
  netResetConnections: (appId: string) => inv('net:resetConnections', [appId]),
  netPickApp: () => inv('net:pickApp'),
  netWatch: (on: boolean) => inv('net:watch', [on]),
  onNetStats: lis('net:stats'),
  onNetStatus: lis('net:status'),
  // data workspace — explorer
  dataSources: () => inv('data:sources'),
  dataRescan: () => inv('data:rescan'),
  dataAddSqlite: () => inv('data:addSqlite'),
  dataConnect: (sourceId: string, creds?: unknown) => inv('data:connect', [sourceId, creds]),
  dataDisconnect: (sourceId: string) => inv('data:disconnect', [sourceId]),
  dataForgetCredentials: (sourceId: string) => inv('data:forgetCredentials', [sourceId]),
  dataSetReadOnly: (sourceId: string, readOnly: boolean) => inv('data:setReadOnly', [sourceId, readOnly]),
  dataStartSource: (sourceId: string) => inv('data:startSource', [sourceId]),
  dataServerInfo: (sourceId: string) => inv('data:serverInfo', [sourceId]),
  dataDatabases: (sourceId: string) => inv('data:databases', [sourceId]),
  dataSchema: (sourceId: string, database: string) => inv('data:schema', [sourceId, database]),
  dataStructure: (sourceId: string, database: string, schema: string | null, object: string) => inv('data:structure', [sourceId, database, schema, object]),
  dataRows: (sourceId: string, database: string, schema: string | null, object: string, req: unknown) => inv('data:rows', [sourceId, database, schema, object, req]),
  dataEdit: (sourceId: string, database: string, schema: string | null, object: string, edits: unknown) => inv('data:edit', [sourceId, database, schema, object, edits]),
  dataQuery: (sourceId: string, database: string, sql: string, opts?: unknown) => inv('data:query', [sourceId, database, sql, opts]),
  dataCancel: (sourceId: string) => inv('data:cancel', [sourceId]),
  dataExport: (sourceId: string, database: string, schema: string | null, object: string, format: string) => inv('data:export', [sourceId, database, schema, object, format]),
  dataCreateDatabase: (sourceId: string, name: string) => inv('data:createDatabase', [sourceId, name]),
  dataDropDatabase: (sourceId: string, name: string) => inv('data:dropDatabase', [sourceId, name]),
  dataUsers: (sourceId: string) => inv('data:users', [sourceId]),
  dataCreateUser: (sourceId: string, user: unknown) => inv('data:createUser', [sourceId, user]),
  dataOpenShell: (sourceId: string, database?: string | null) => inv('data:openShell', [sourceId, database]),
  dataRedisScan: (sourceId: string, db: number, pattern: string, cursor: string, count: number) => inv('data:redisScan', [sourceId, db, pattern, cursor, count]),
  dataRedisGet: (sourceId: string, db: number, key: string) => inv('data:redisGet', [sourceId, db, key]),
  dataRedisDelete: (sourceId: string, db: number, keys: string[]) => inv('data:redisDelete', [sourceId, db, keys]),
  dataMongoFind: (sourceId: string, database: string, collection: string, req: unknown) => inv('data:mongoFind', [sourceId, database, collection, req]),
  // data workspace — containers
  dockerOverview: () => inv('docker:overview'),
  dockerContainersAll: () => inv('docker:containersAll'),
  dockerContainer: (id: string) => inv('docker:container', [id]),
  dockerAction: (id: string, action: string) => inv('docker:action', [id, action]),
  dockerStats: () => inv('docker:stats'),
  dockerLogs: (id: string, tail: number) => inv('docker:logs', [id, tail]),
  dockerFollowLogs: (id: string, on: boolean) => inv('docker:followLogs', [id, on]),
  dockerShell: (id: string, shell?: string | null) => inv('docker:shell', [id, shell]),
  dockerImages: () => inv('docker:images'),
  dockerRemoveImage: (id: string, force: boolean) => inv('docker:removeImage', [id, force]),
  dockerPull: (image: string) => inv('docker:pull', [image]),
  dockerVolumes: () => inv('docker:volumes'),
  dockerRemoveVolume: (name: string) => inv('docker:removeVolume', [name]),
  dockerNetworks: () => inv('docker:networks'),
  dockerComposeProjects: () => inv('docker:composeProjects'),
  dockerComposeAction: (name: string, action: string) => inv('docker:composeAction', [name, action]),
  dockerPrune: (what: string) => inv('docker:prune', [what]),
  onDockerChanged: lis('docker:changed'),
  onDockerContainerLog: lis('docker:containerLog'),
  onDockerPullProgress: lis('docker:pullProgress'),
  // remote hosts (SSH)
  remoteHosts: () => inv('remote:hosts'),
  remoteSaveHost: (input: unknown) => inv('remote:saveHost', [input]),
  remoteDeleteHost: (id: string) => inv('remote:deleteHost', [id]),
  remotePickKey: () => inv('remote:pickKey'),
  remoteTest: (input: unknown) => inv('remote:test', [input]),
  remoteTrustHostKey: (id: string, fingerprint: string) => inv('remote:trustHostKey', [id, fingerprint]),
  remoteConnect: (id: string) => inv('remote:connect', [id]),
  remoteDisconnect: (id: string) => inv('remote:disconnect', [id]),
  remoteStatus: () => inv('remote:status'),
  remoteTerminal: (id: string) => inv('remote:terminal', [id]),
  remoteMetrics: (id: string) => inv('remote:metrics', [id]),
  remoteServices: (id: string) => inv('remote:services', [id]),
  remoteServiceAction: (id: string, unit: string, action: string) => inv('remote:serviceAction', [id, unit, action]),
  remoteProcesses: (id: string) => inv('remote:processes', [id]),
  remoteLogs: (id: string, unit: string | null, lines: number) => inv('remote:logs', [id, unit, lines]),
  dockerContext: () => inv('docker:context'),
  dockerSetContext: (hostId: string | null) => inv('docker:setContext', [hostId]),
  onRemoteStatus: lis('remote:status'),
  onDockerContextChanged: lis('docker:contextChanged'),
}

/** True when running inside the Tauri desktop shell (WebView2 with the Rust backend). */
export const isTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window

if (isTauri) {
  ;(window as unknown as { api: typeof api }).api = api
}

/**
 * The bridge itself, or null outside Tauri. `lib/ipc.ts` imports this binding
 * directly instead of relying on the side effect above: the production bundle
 * splits ipc.ts into its own shared chunk, which the entry chunk imports — and
 * so evaluates — BEFORE the entry body that sets `window.api`. Reading only
 * `window.api` there made every packaged build fall back to the browser mock
 * ("Sign in is only available in the DevFlow desktop app."). A direct import
 * makes the bundler order this module first, whatever the chunking.
 */
export const tauriApi: typeof api | null = isTauri ? api : null
