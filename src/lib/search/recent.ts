/** Recently opened search results and recent queries (localStorage). */
import { create } from 'zustand'

const ITEMS_KEY = 'devflow.search.recentItems'
const QUERIES_KEY = 'devflow.search.recentQueries'
const MAX_ITEMS = 12
const MAX_QUERIES = 8

function load(key: string): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(key) ?? '[]')
    return Array.isArray(v) ? v.filter((x) => typeof x === 'string') : []
  } catch {
    return []
  }
}

function save(key: string, v: string[]) {
  try {
    localStorage.setItem(key, JSON.stringify(v))
  } catch {
    /* storage full / disabled: recents are a nicety */
  }
}

interface RecentState {
  items: string[]
  queries: string[]
  pushItem: (id: string) => void
  pushQuery: (q: string) => void
  removeQuery: (q: string) => void
  clear: () => void
}

export const useSearchRecent = create<RecentState>((set, get) => ({
  items: load(ITEMS_KEY),
  queries: load(QUERIES_KEY),
  pushItem: (id) => {
    const items = [id, ...get().items.filter((x) => x !== id)].slice(0, MAX_ITEMS)
    save(ITEMS_KEY, items)
    set({ items })
  },
  pushQuery: (q) => {
    const t = q.trim()
    if (t.length < 2) return
    const queries = [t, ...get().queries.filter((x) => x.toLowerCase() !== t.toLowerCase())].slice(0, MAX_QUERIES)
    save(QUERIES_KEY, queries)
    set({ queries })
  },
  removeQuery: (q) => {
    const queries = get().queries.filter((x) => x !== q)
    save(QUERIES_KEY, queries)
    set({ queries })
  },
  clear: () => {
    save(ITEMS_KEY, [])
    save(QUERIES_KEY, [])
    set({ items: [], queries: [] })
  },
}))
