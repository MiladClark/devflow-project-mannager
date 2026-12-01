const STORAGE_KEY = 'devflow-sidebar-pinned'

export function getSidebarPinned(): boolean {
  try {
    return localStorage.getItem(STORAGE_KEY) === '1'
  } catch {
    return false
  }
}

export function setSidebarPinned(pinned: boolean) {
  try {
    localStorage.setItem(STORAGE_KEY, pinned ? '1' : '0')
  } catch {
    /* ignore */
  }
}

const OPEN_KEY = 'devflow-sidebar-open-items'

/** Parent nav items the user expanded (by navItemId). */
export function getOpenNavItems(): string[] {
  try {
    const raw = localStorage.getItem(OPEN_KEY)
    const parsed = raw ? (JSON.parse(raw) as unknown) : null
    return Array.isArray(parsed) ? parsed.filter((x): x is string => typeof x === 'string') : []
  } catch {
    return []
  }
}

export function setOpenNavItems(ids: string[]) {
  try {
    localStorage.setItem(OPEN_KEY, JSON.stringify(ids))
  } catch {
    /* ignore */
  }
}
