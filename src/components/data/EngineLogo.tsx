import { Anchor, Database, Feather, Fish, Layers, Leaf, type LucideIcon } from 'lucide-react'
import type { DbEngine } from '../../shared/data'
import { engineMeta } from '../../lib/data-format'

const GLYPH: Record<DbEngine, LucideIcon> = {
  postgres: Database,
  mysql: Fish,
  mariadb: Anchor,
  sqlite: Feather,
  mongodb: Leaf,
  redis: Layers,
}

/**
 * Engine mark: a brand-tinted tile with the engine glyph. Colours come from the
 * `--eng-*` tokens (index.css) so they keep AA contrast in every theme/mode.
 */
export function EngineLogo({
  engine,
  size = 28,
  muted = false,
  className = '',
}: {
  engine: DbEngine
  size?: number
  /** greyed out (stopped source) */
  muted?: boolean
  className?: string
}) {
  const Icon = GLYPH[engine] ?? Database
  const color = muted ? 'var(--color-slate-500)' : engineMeta(engine).color
  const radius = size >= 32 ? 10 : size >= 22 ? 7 : 5
  return (
    <span
      className={`inline-flex shrink-0 items-center justify-center ${className}`}
      style={{
        width: size,
        height: size,
        borderRadius: radius,
        color,
        background: `color-mix(in srgb, ${color} ${muted ? 10 : 14}%, transparent)`,
        boxShadow: `inset 0 0 0 1px color-mix(in srgb, ${color} ${muted ? 16 : 26}%, transparent)`,
      }}
      aria-hidden
    >
      <Icon size={Math.round(size * 0.56)} strokeWidth={2} />
    </span>
  )
}

/** Bare glyph (no tile) for dense rows like the tree. */
export function EngineGlyph({ engine, size = 14, muted = false }: { engine: DbEngine; size?: number; muted?: boolean }) {
  const Icon = GLYPH[engine] ?? Database
  return <Icon size={size} strokeWidth={2} style={{ color: muted ? 'var(--color-slate-500)' : engineMeta(engine).color }} aria-hidden />
}
