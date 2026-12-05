/**
 * `?focus=<text>` on any route: once the page has rendered, scroll to the
 * element whose visible text is <text> (a heading, a label, a setting name, a
 * list row) and flash it. This is how search results land on a setting or a
 * section inside a page without every page declaring anchors.
 *
 * Elements can also opt in explicitly with `data-search-anchor="<text>"`.
 */
import { useEffect } from 'react'
import { useLocation, useNavigate } from 'react-router-dom'

const norm = (s: string) => s.replace(/\s+/g, ' ').trim().toLowerCase()

/** Candidate selectors, most specific first. */
const TIERS = [
  'h1, h2, h3, h4, h5, h6, legend',
  'label, dt, th, summary',
  'button, a, [role="tab"], [role="row"], li, td, p, span, code, div',
]

function textOf(el: Element): string {
  return norm((el as HTMLElement).innerText ?? el.textContent ?? '')
}

function visible(el: Element): boolean {
  const r = (el as HTMLElement).getBoundingClientRect()
  return r.width > 0 && r.height > 0
}

export function findFocusTarget(root: ParentNode, target: string): HTMLElement | null {
  const want = norm(target)
  if (!want) return null
  const explicit = root.querySelector(`[data-search-anchor="${CSS.escape(target)}"]`)
  if (explicit) return explicit as HTMLElement
  for (const sel of TIERS) {
    let best: HTMLElement | null = null
    let bestLen = Infinity
    for (const el of root.querySelectorAll(sel)) {
      if (!visible(el)) continue
      const t = textOf(el)
      if (!t) continue
      // exact text, or the element starts with it ("Port rules" + a hint line) — prefer the tightest element
      const exact = t === want
      const starts = !exact && t.startsWith(want) && t.length <= want.length + 60
      if (!exact && !starts) continue
      const len = exact ? t.length - 0.5 : t.length
      if (len < bestLen) {
        best = el as HTMLElement
        bestLen = len
      }
    }
    if (best) return best
  }
  // inputs whose value is the text (e.g. an env key in an editor row)
  for (const el of root.querySelectorAll('input, textarea')) {
    const v = (el as HTMLInputElement).value
    if (v && norm(v) === want && visible(el)) return el as HTMLElement
  }
  return null
}

/** The block worth highlighting around a matched label: its row/field/section. */
function highlightBox(el: HTMLElement): HTMLElement {
  const row = el.closest('[data-search-row], label, li, tr, dl > div')
  if (row && (row as HTMLElement).offsetHeight < 260) return row as HTMLElement
  const parent = el.parentElement
  if (parent && parent.offsetHeight < 200 && parent.tagName !== 'MAIN') return parent
  return el
}

export function useFocusTarget() {
  const location = useLocation()
  const navigate = useNavigate()
  useEffect(() => {
    const params = new URLSearchParams(location.search)
    const target = params.get('focus')
    if (!target) return
    let cancelled = false
    let tries = 0
    let timer: ReturnType<typeof setTimeout> | undefined
    const done = () => {
      // drop ?focus so a reload / back doesn't jump again
      params.delete('focus')
      const search = params.toString()
      navigate({ pathname: location.pathname, search: search ? `?${search}` : '' }, { replace: true })
    }
    const attempt = () => {
      if (cancelled) return
      const root = document.querySelector('main') ?? document.body
      const el = findFocusTarget(root, target)
      if (el) {
        const box = highlightBox(el)
        box.scrollIntoView({ behavior: 'smooth', block: 'center' })
        box.classList.remove('search-focus-flash')
        void box.offsetWidth // restart the animation if it's already applied
        box.classList.add('search-focus-flash')
        setTimeout(() => box.classList.remove('search-focus-flash'), 2400)
        if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) el.focus({ preventScroll: true })
        done()
        return
      }
      // lazy pages and async lists: keep looking for a few seconds
      if (++tries < 40) timer = setTimeout(attempt, 120)
      else done()
    }
    timer = setTimeout(attempt, 60)
    return () => {
      cancelled = true
      if (timer) clearTimeout(timer)
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [location.pathname, location.search])
}
