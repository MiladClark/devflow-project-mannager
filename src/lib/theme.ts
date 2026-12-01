import { useSyncExternalStore } from 'react'

/** What the user picked. `system` follows the OS `prefers-color-scheme` live. */
export type ThemeMode = 'dark' | 'light' | 'system'
/** What is actually painted (`html[data-mode]`). */
export type ResolvedMode = 'dark' | 'light'

export interface ThemeDef {
  id: string
  name: string
  /** short descriptor shown in pickers (optional) */
  hint?: string
  /** swatch colors for the picker */
  accent: { dark: string; light: string }
  surface: { dark: string; light: string }
}

export const THEMES: ThemeDef[] = [
  { id: 'ocean', name: 'Ocean', accent: { dark: '#22d3ee', light: '#096a8b' }, surface: { dark: '#0b1120', light: '#eef3f8' } },
  { id: 'violet', name: 'Violet', accent: { dark: '#a78bfa', light: '#7234e4' }, surface: { dark: '#100b20', light: '#f3f0fa' } },
  { id: 'emerald', name: 'Emerald', accent: { dark: '#34d399', light: '#036b4d' }, surface: { dark: '#0a1712', light: '#eef6f1' } },
  { id: 'sunset', name: 'Sunset', accent: { dark: '#fb923c', light: '#b0390a' }, surface: { dark: '#171007', light: '#faf4ec' } },
  { id: 'rose', name: 'Rose', accent: { dark: '#fb7185', light: '#c0143a' }, surface: { dark: '#170b10', light: '#faf0f3' } },
  { id: 'granite', name: 'Graphite', accent: { dark: '#9db2d6', light: '#475569' }, surface: { dark: '#0d0e12', light: '#e9eaee' } },
  {
    id: 'clarkfloor',
    name: 'Clark Floor',
    hint: 'Liquid glass over a living aurora',
    accent: { dark: '#6cb4ff', light: '#1a58c8' },
    surface: { dark: '#111a30', light: '#e7ecf7' },
  },
  {
    id: 'calm',
    name: 'Calm',
    hint: 'Low-glare, easy on the eyes',
    accent: { dark: '#7ea6e0', light: '#2f5f9e' },
    surface: { dark: '#1c1e22', light: '#f2f1ec' },
  },
]

const STORAGE_KEY = 'devflow-theme'

export interface ThemeChoice {
  theme: string
  mode: ThemeMode
}

const DEFAULT: ThemeChoice = { theme: 'clarkfloor', mode: 'light' }
const MODES: ThemeMode[] = ['dark', 'light', 'system']

function readStored(): ThemeChoice {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return DEFAULT
    const parsed = JSON.parse(raw) as Partial<ThemeChoice>
    // older builds stored only 'dark' | 'light' — both are still valid modes
    const theme = THEMES.some((t) => t.id === parsed.theme) ? (parsed.theme as string) : DEFAULT.theme
    const mode = MODES.includes(parsed.mode as ThemeMode) ? (parsed.mode as ThemeMode) : DEFAULT.mode
    return { theme, mode }
  } catch {
    return DEFAULT
  }
}

// ---------- live store (Settings page, account menu and command palette stay in sync) ----------

let current: ThemeChoice = typeof window === 'undefined' ? DEFAULT : readStored()
const listeners = new Set<() => void>()
let mediaQuery: MediaQueryList | null = null

function systemPrefersDark(): boolean {
  if (typeof window === 'undefined' || !window.matchMedia) return true
  return window.matchMedia('(prefers-color-scheme: dark)').matches
}

export function resolveMode(mode: ThemeMode): ResolvedMode {
  if (mode === 'system') return systemPrefersDark() ? 'dark' : 'light'
  return mode
}

function paint(choice: ThemeChoice) {
  const root = document.documentElement
  const resolved = resolveMode(choice.mode)
  root.dataset.theme = choice.theme
  root.dataset.mode = resolved
  root.dataset.modePref = choice.mode
  root.style.colorScheme = resolved
}

function ensureSystemListener() {
  if (mediaQuery || typeof window === 'undefined' || !window.matchMedia) return
  mediaQuery = window.matchMedia('(prefers-color-scheme: dark)')
  mediaQuery.addEventListener('change', () => {
    if (current.mode !== 'system') return
    paint(current)
    listeners.forEach((l) => l())
  })
}

export function getThemeChoice(): ThemeChoice {
  return current
}

export function applyTheme(choice: ThemeChoice) {
  current = { theme: choice.theme, mode: choice.mode }
  paint(current)
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(current))
  } catch {
    /* ignore */
  }
  listeners.forEach((l) => l())
}

/** Patch the current choice (theme and/or mode) and apply it instantly. */
export function setThemeChoice(patch: Partial<ThemeChoice>) {
  applyTheme({ ...current, ...patch })
}

export function subscribeTheme(cb: () => void): () => void {
  listeners.add(cb)
  return () => listeners.delete(cb)
}

/** The resolved mode actually on screen right now (system mode → OS preference). */
export function getResolvedMode(): ResolvedMode {
  return resolveMode(current.mode)
}

/** React hook — re-renders when the theme, mode or (in system mode) the OS scheme changes. */
export function useThemeChoice(): ThemeChoice & { resolved: ResolvedMode } {
  const choice = useSyncExternalStore(subscribeTheme, getThemeChoice, getThemeChoice)
  const resolved = useSyncExternalStore(subscribeTheme, getResolvedMode, getResolvedMode)
  return { ...choice, resolved }
}

export function initTheme() {
  current = readStored()
  paint(current)
  ensureSystemListener()
}
