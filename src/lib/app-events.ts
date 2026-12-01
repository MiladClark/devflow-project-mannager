/**
 * Tiny app-wide UI events for components that live far apart in the tree
 * (e.g. the account menu in the TopBar opening the shortcut sheet owned by
 * App.tsx). Window CustomEvents keep it dependency-free.
 */

const OPEN_SHORTCUTS = 'devflow:open-shortcuts'

export function openShortcutHelp() {
  window.dispatchEvent(new CustomEvent(OPEN_SHORTCUTS))
}

export function onOpenShortcutHelp(cb: () => void): () => void {
  const handler = () => cb()
  window.addEventListener(OPEN_SHORTCUTS, handler)
  return () => window.removeEventListener(OPEN_SHORTCUTS, handler)
}
