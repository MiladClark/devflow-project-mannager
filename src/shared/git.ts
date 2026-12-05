/**
 * Git workspace + GitHub — the contract shared by crates/projects
 * (git_ops.rs, github.rs) and the UI. camelCase JSON; dates are ms since the
 * Unix epoch for git data and ISO strings for GitHub data (as gh prints them).
 *
 * Reads answer `{ ok: true, data }` or `{ ok: false, error }`; every mutation
 * goes through `gitOp` / `ghOp` and answers a GitActionResult.
 */
import type { GitActionResult } from './types'

export type GitRead<T> = { ok: true; data: T } | { ok: false; error: string }

// ------------------------------------------------------------------ git data

export interface GitRefLabel {
  /** head (detached HEAD) | branch | remote | tag */
  kind: 'head' | 'branch' | 'remote' | 'tag'
  name: string
}

export interface GitCommit {
  sha: string
  shortSha: string
  parents: string[]
  author: string
  email: string
  date: number
  committer: string
  committed: number
  subject: string
  refs: GitRefLabel[]
  isHead: boolean
}

export interface GitLogPage {
  commits: GitCommit[]
  hasMore: boolean
}

export interface GitLogOpts {
  ref?: string
  all?: boolean
  skip?: number
  limit?: number
  search?: string
  author?: string
  path?: string
}

export interface GitFileStat {
  path: string
  oldPath?: string
  /** A | M | D | R | C | T | U */
  status: string
  additions: number
  deletions: number
  binary: boolean
  /** a stash's untracked file */
  untracked?: boolean
}

export interface GitDiffTotals {
  files: number
  additions: number
  deletions: number
}

export interface GitCommitDetail extends Omit<GitCommit, 'shortSha'> {
  shortSha: string
  committerEmail: string
  body: string
  files: GitFileStat[]
  stats: GitDiffTotals
}

export interface GitBranch {
  name: string
  fullRef: string
  sha: string
  isCurrent: boolean
  isRemote: boolean
  remote?: string
  branch: string
  upstream?: string
  ahead: number
  behind: number
  gone: boolean
  date: number
  author: string
  subject: string
}

export interface GitBranches {
  local: GitBranch[]
  remote: GitBranch[]
}

export interface GitCompare {
  base: string
  head: string
  ahead: number
  behind: number
  mergeBase: string | null
  commits: GitCommit[]
  files: GitFileStat[]
  stats: GitDiffTotals
}

export interface GitStash {
  index: number
  ref: string
  sha: string
  message: string
  branch?: string
  date: number
}

export interface GitTag {
  name: string
  sha: string
  annotated: boolean
  date: number
  subject: string
  tagger?: string
}

export interface GhRepoRef {
  host: string
  owner: string
  name: string
}

export interface GitRemote {
  name: string
  fetchUrl: string
  pushUrl: string
  github?: GhRepoRef
  webUrl?: string
}

export interface GitConfigScopes {
  local: Record<string, string>
  global: Record<string, string>
}

export interface GitIgnoreFile {
  path: string
  content: string
  exists: boolean
}

export interface GitPatch {
  patch: string
  truncated: boolean
}

export type GitDiffReq =
  | { kind: 'worktree'; path: string; untracked?: boolean }
  | { kind: 'index'; path: string; origPath?: string }
  | { kind: 'commit'; sha: string; parent?: string | null; path?: string; oldPath?: string }
  | { kind: 'range'; from: string; to: string; path?: string; oldPath?: string; threeDot?: boolean }
  | { kind: 'stash'; index: number; path?: string; untracked?: boolean }

export interface GitDiffOpts {
  ignoreWhitespace?: boolean
  context?: number
}

export type CheckoutMode = 'carry' | 'stash' | 'force'
export type SeqOp = 'merge' | 'rebase' | 'cherry-pick' | 'revert'

/** Every git mutation (`git:op`). */
export type GitOp =
  | { type: 'stage'; paths?: string[]; all?: boolean }
  | { type: 'unstage'; paths?: string[]; all?: boolean }
  | { type: 'discard'; paths?: string[]; untracked?: string[] }
  | { type: 'discardAll'; includeStaged?: boolean }
  | { type: 'applyPatch'; patch: string; cached?: boolean; reverse?: boolean }
  | { type: 'commit'; message: string; body?: string; amend?: boolean; signoff?: boolean; noVerify?: boolean; allowEmpty?: boolean }
  | { type: 'undoLastCommit' }
  | { type: 'checkout'; branch: string; mode?: CheckoutMode }
  | { type: 'checkoutRemote'; remoteBranch: string; localName?: string; mode?: CheckoutMode }
  | { type: 'checkoutDetached'; rev: string; mode?: CheckoutMode }
  | { type: 'createBranch'; name: string; start?: string; checkout?: boolean }
  | { type: 'renameBranch'; from: string; to: string }
  | { type: 'deleteBranch'; name: string; force?: boolean }
  | { type: 'deleteRemoteBranch'; remote: string; branch: string }
  | { type: 'setUpstream'; branch: string; upstream?: string | null }
  | { type: 'merge'; rev: string; strategy?: 'default' | 'noFf' | 'ffOnly' | 'squash'; message?: string }
  | { type: 'rebase'; onto: string; autostash?: boolean }
  | { type: 'continueOp'; op: SeqOp }
  | { type: 'abortOp'; op: SeqOp }
  | { type: 'skipOp'; op: SeqOp }
  | { type: 'cherryPick'; revs: string[]; noCommit?: boolean }
  | { type: 'revert'; rev: string; noCommit?: boolean }
  | { type: 'reset'; rev: string; mode: 'soft' | 'mixed' | 'hard' }
  | { type: 'stashPush'; message?: string; includeUntracked?: boolean; keepIndex?: boolean; staged?: boolean; paths?: string[] }
  | { type: 'stashApply'; index: number; pop?: boolean; reinstateIndex?: boolean }
  | { type: 'stashDrop'; index: number }
  | { type: 'stashBranch'; index: number; name: string }
  | { type: 'createTag'; name: string; rev?: string; message?: string }
  | { type: 'deleteTag'; name: string }
  | { type: 'pushTag'; remote: string; name: string }
  | { type: 'pushTags'; remote: string }
  | { type: 'deleteRemoteTag'; remote: string; name: string }
  | { type: 'fetch'; remote?: string; all?: boolean; prune?: boolean; tags?: boolean }
  | { type: 'pull'; mode?: 'default' | 'merge' | 'rebase' | 'ffOnly'; autostash?: boolean }
  | { type: 'push'; remote?: string; branch?: string; force?: 'none' | 'lease' | 'force'; followTags?: boolean; setUpstream?: boolean }
  | { type: 'addRemote'; name: string; url: string }
  | { type: 'removeRemote'; name: string }
  | { type: 'renameRemote'; from: string; to: string }
  | { type: 'setRemoteUrl'; name: string; url: string; push?: boolean }
  | { type: 'setConfig'; key: string; value?: string | null; global?: boolean }
  | { type: 'resolve'; path: string; side: 'ours' | 'theirs' }
  | { type: 'addIgnore'; pattern: string }

// ------------------------------------------------------------------ GitHub (gh)

export interface GhAccount {
  host: string
  login: string
  active: boolean
  state: string
  error?: string | null
  scopes: string
  tokenSource: string
  gitProtocol: string
}

export interface GhStatus {
  installed: boolean
  version?: string
  authenticated: boolean
  login?: string | null
  host?: string
  accounts: GhAccount[]
  repo: (GhRepoRef & { slug: string; url: string; remote: string }) | null
  repoError?: string | null
}

export interface GhUser {
  login: string
  name?: string
  id?: string
  is_bot?: boolean
}

export interface GhLabel {
  id?: string
  name: string
  color?: string
  description?: string
}

/** an entry of statusCheckRollup: a CheckRun or a StatusContext */
export interface GhCheck {
  __typename?: 'CheckRun' | 'StatusContext'
  name?: string
  context?: string
  workflowName?: string
  status?: string
  conclusion?: string
  state?: string
  detailsUrl?: string
  targetUrl?: string
  description?: string
  startedAt?: string
  completedAt?: string
}

export type GhPrState = 'OPEN' | 'CLOSED' | 'MERGED'
export type GhReviewDecision = 'APPROVED' | 'CHANGES_REQUESTED' | 'REVIEW_REQUIRED' | '' | null

export interface GhPullRequest {
  number: number
  title: string
  state: GhPrState
  isDraft: boolean
  author: GhUser
  headRefName: string
  baseRefName: string
  createdAt: string
  updatedAt: string
  url: string
  reviewDecision?: GhReviewDecision
  labels: GhLabel[]
  additions: number
  deletions: number
  changedFiles: number
  statusCheckRollup?: GhCheck[] | null
  isCrossRepository?: boolean
  headRepositoryOwner?: { login: string } | null
  reviewRequests?: Array<{ login?: string; name?: string; slug?: string }>
  assignees?: GhUser[]
  mergeable?: 'MERGEABLE' | 'CONFLICTING' | 'UNKNOWN' | string
  milestone?: { title: string; number?: number } | null
}

export interface GhComment {
  id?: string
  author: GhUser
  body: string
  createdAt: string
  url?: string
  authorAssociation?: string
}

export interface GhReview {
  id?: string
  author: GhUser
  body: string
  state: 'APPROVED' | 'CHANGES_REQUESTED' | 'COMMENTED' | 'DISMISSED' | 'PENDING' | string
  submittedAt?: string
}

export interface GhPrCommit {
  oid: string
  messageHeadline: string
  messageBody?: string
  authoredDate?: string
  committedDate?: string
  authors?: Array<{ login?: string; name?: string; email?: string }>
}

export interface GhPrFile {
  path: string
  additions: number
  deletions: number
  changeType?: string
}

export interface GhPullRequestDetail extends GhPullRequest {
  body: string
  headRefOid?: string
  closedAt?: string | null
  mergedAt?: string | null
  mergedBy?: GhUser | null
  mergeStateStatus?: string
  reviews?: GhReview[]
  latestReviews?: GhReview[]
  comments?: GhComment[]
  commits?: GhPrCommit[]
  files?: GhPrFile[]
  maintainerCanModify?: boolean
  autoMergeRequest?: { mergeMethod?: string; enabledAt?: string } | null
  closingIssuesReferences?: Array<{ number: number; url?: string; title?: string }>
}

export interface GhRepoInfo {
  nameWithOwner: string
  name: string
  owner: { login: string }
  description?: string | null
  url: string
  sshUrl?: string
  homepageUrl?: string | null
  isPrivate: boolean
  visibility?: string
  isFork: boolean
  parent?: { nameWithOwner?: string; name?: string; owner?: { login: string } } | null
  isArchived?: boolean
  defaultBranchRef?: { name: string } | null
  stargazerCount: number
  forkCount: number
  watchers?: { totalCount: number }
  primaryLanguage?: { name: string } | null
  licenseInfo?: { name?: string; key?: string; spdxId?: string } | null
  pushedAt?: string
  createdAt?: string
  diskUsage?: number
  viewerPermission?: string
  viewerHasStarred?: boolean
  squashMergeAllowed?: boolean
  mergeCommitAllowed?: boolean
  rebaseMergeAllowed?: boolean
  deleteBranchOnMerge?: boolean
  viewerDefaultMergeMethod?: string
  hasIssuesEnabled?: boolean
  hasWikiEnabled?: boolean
  hasDiscussionsEnabled?: boolean
  repositoryTopics?: Array<{ name: string }> | null
  latestRelease?: { name?: string; tagName?: string; url?: string; publishedAt?: string } | null
  issues?: { totalCount: number }
  pullRequests?: { totalCount: number }
}

export interface GhRepoMeta {
  assignableUsers?: GhUser[]
  labels?: GhLabel[]
  pullRequestTemplates?: Array<{ filename?: string; body: string }>
  milestones?: Array<{ title: string; number?: number }>
}

export interface GhRun {
  databaseId: number
  number: number
  displayTitle: string
  name: string
  workflowName: string
  status: string
  conclusion: string
  event: string
  headBranch: string
  headSha: string
  createdAt: string
  updatedAt: string
  startedAt?: string
  url: string
  attempt?: number
}

export interface GhIssue {
  number: number
  title: string
  state: 'OPEN' | 'CLOSED'
  stateReason?: string
  author: GhUser
  labels: GhLabel[]
  assignees: GhUser[]
  createdAt: string
  updatedAt: string
  closedAt?: string | null
  url: string
  milestone?: { title: string } | null
}

export interface GhPrListOpts {
  remote?: string
  state?: 'open' | 'closed' | 'merged' | 'all'
  filter?: 'all' | 'mine' | 'review' | 'assigned'
  search?: string
  limit?: number
  base?: string
  head?: string
}

export interface GhListOpts {
  remote?: string
  state?: 'open' | 'closed' | 'all'
  filter?: 'all' | 'mine' | 'assigned'
  search?: string
  branch?: string
  limit?: number
}

export type GhOp =
  | {
      type: 'prCreate'
      base: string
      head: string
      title: string
      body?: string
      draft?: boolean
      reviewers?: string[]
      assignees?: string[]
      labels?: string[]
      milestone?: string
    }
  | { type: 'prCheckout'; number: number; branch?: string; force?: boolean }
  | {
      type: 'prMerge'
      number: number
      method: 'merge' | 'squash' | 'rebase'
      deleteBranch?: boolean
      auto?: boolean
      admin?: boolean
      subject?: string
      body?: string
    }
  | { type: 'prReview'; number: number; event: 'approve' | 'requestChanges' | 'comment'; body?: string }
  | { type: 'prComment'; number: number; body: string }
  | { type: 'prClose'; number: number; comment?: string; deleteBranch?: boolean }
  | { type: 'prReopen'; number: number }
  | { type: 'prReady'; number: number; undo?: boolean }
  | {
      type: 'prEdit'
      number: number
      title?: string
      body?: string
      base?: string
      addReviewers?: string[]
      removeReviewers?: string[]
      addLabels?: string[]
      removeLabels?: string[]
      addAssignees?: string[]
      removeAssignees?: string[]
    }
  | { type: 'runRerun'; id: number; failedOnly?: boolean }
  | { type: 'runCancel'; id: number }

/** window.api surface for the Git workspace. */
export interface GitApi {
  gitBranches(projectId: string): Promise<GitRead<GitBranches>>
  gitLog(projectId: string, opts?: GitLogOpts): Promise<GitRead<GitLogPage>>
  gitCommitDetail(projectId: string, rev: string): Promise<GitRead<GitCommitDetail>>
  gitDiff(projectId: string, req: GitDiffReq, opts?: GitDiffOpts): Promise<GitRead<GitPatch>>
  gitCompare(projectId: string, base: string, head: string): Promise<GitRead<GitCompare>>
  gitStashes(projectId: string): Promise<GitRead<GitStash[]>>
  gitStashFiles(projectId: string, index: number): Promise<GitRead<{ files: GitFileStat[]; stats: GitDiffTotals }>>
  gitTags(projectId: string): Promise<GitRead<GitTag[]>>
  gitRemotes(projectId: string): Promise<GitRead<GitRemote[]>>
  gitConfig(projectId: string): Promise<GitRead<GitConfigScopes>>
  gitReadIgnore(projectId: string): Promise<GitRead<GitIgnoreFile>>
  gitWriteIgnore(projectId: string, content: string): Promise<GitRead<{ path: string }>>
  gitOp(projectId: string, op: GitOp): Promise<GitActionResult>
  ghStatus(projectId: string, remote?: string): Promise<GitRead<GhStatus>>
  ghRepo(projectId: string, remote?: string): Promise<GitRead<GhRepoInfo>>
  ghRepoMeta(projectId: string, remote?: string): Promise<GitRead<GhRepoMeta>>
  ghPrs(projectId: string, opts?: GhPrListOpts): Promise<GitRead<GhPullRequest[]>>
  ghPr(projectId: string, number: number, remote?: string): Promise<GitRead<GhPullRequestDetail>>
  ghPrDiff(projectId: string, number: number, remote?: string): Promise<GitRead<GitPatch>>
  ghRuns(projectId: string, opts?: GhListOpts): Promise<GitRead<GhRun[]>>
  ghIssues(projectId: string, opts?: GhListOpts): Promise<GitRead<GhIssue[]>>
  ghOp(projectId: string, op: GhOp, remote?: string): Promise<GitActionResult>
}
