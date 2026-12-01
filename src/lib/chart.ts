import type { CSSProperties } from 'react'

/**
 * Theme-aware props for a recharts `<Tooltip>` using the default content.
 * Recharts paints a white box with #ccc border inline by default; these route
 * every colour through the theme tokens (and the glass class in Clark Floor).
 */
export const chartTooltipProps = {
  wrapperClassName: 'app-frost-popover',
  contentStyle: {
    backgroundColor: 'var(--chart-tip-bg)',
    border: '1px solid var(--color-edge)',
    borderRadius: 12,
    padding: '6px 10px',
    fontSize: 12,
    color: 'var(--color-slate-200)',
  } satisfies CSSProperties,
  itemStyle: { color: 'var(--color-slate-200)', padding: 0 } satisfies CSSProperties,
  labelStyle: { color: 'var(--color-slate-400)' } satisfies CSSProperties,
  cursor: { stroke: 'var(--color-slate-600)', strokeDasharray: '3 3' },
}
