/**
 * Network formatting. Rates/sizes arrive in bytes (per second); everything is
 * SI (1 KB = 1000 B) so MB/s ↔ Mbps conversions are exact (1 MB/s = 8 Mbps).
 */

export type RateUnit = 'bytes' | 'bits'

function trim(n: number, digits: number): string {
  return n.toFixed(digits).replace(/\.0+$/, '').replace(/(\.\d*?)0+$/, '$1')
}

function digitsFor(v: number): number {
  return v < 10 ? 2 : v < 100 ? 1 : 0
}

/** { value, unit } so the number and its unit can be styled separately. */
export function rateParts(bytesPerSec: number, unit: RateUnit = 'bytes'): { value: string; unit: string } {
  const b = Math.max(0, bytesPerSec || 0)
  if (unit === 'bits') {
    const bits = b * 8
    if (bits < 1e3) return { value: String(Math.round(bits)), unit: 'bps' }
    if (bits < 1e6) return { value: (bits / 1e3).toFixed(digitsFor(bits / 1e3) > 1 ? 1 : digitsFor(bits / 1e3)), unit: 'Kbps' }
    if (bits < 1e9) return { value: (bits / 1e6).toFixed(digitsFor(bits / 1e6)), unit: 'Mbps' }
    return { value: (bits / 1e9).toFixed(2), unit: 'Gbps' }
  }
  if (b < 1e3) return { value: String(Math.round(b)), unit: 'B/s' }
  if (b < 1e6) return { value: (b / 1e3).toFixed(b < 1e5 ? 1 : 0), unit: 'KB/s' }
  if (b < 1e9) return { value: (b / 1e6).toFixed(digitsFor(b / 1e6)), unit: 'MB/s' }
  return { value: (b / 1e9).toFixed(2), unit: 'GB/s' }
}

export function formatRate(bytesPerSec: number, unit: RateUnit = 'bytes'): string {
  const p = rateParts(bytesPerSec, unit)
  return `${p.value} ${p.unit}`
}

/** Bytes → "14.2 GB", "820 MB", "12.4 KB". */
export function formatSize(bytes: number): string {
  const b = Math.max(0, bytes || 0)
  if (b < 1e3) return `${Math.round(b)} B`
  if (b < 1e6) return `${trim(b / 1e3, b < 1e5 ? 1 : 0)} KB`
  if (b < 1e9) return `${trim(b / 1e6, b < 1e8 ? 1 : 0)} MB`
  if (b < 1e12) return `${trim(b / 1e9, b < 1e11 ? 1 : 0)} GB`
  return `${trim(b / 1e12, 1)} TB`
}

/** Link speed in bits/s (Windows reports adapter link speed in bits). */
export function formatLinkSpeed(bitsPerSec: number | null | undefined): string | null {
  if (!bitsPerSec) return null
  if (bitsPerSec >= 1e9) return `${trim(bitsPerSec / 1e9, 1)} Gbps`
  if (bitsPerSec >= 1e6) return `${trim(bitsPerSec / 1e6, 1)} Mbps`
  return `${trim(bitsPerSec / 1e3, 0)} Kbps`
}

export function formatLatency(ms: number | null | undefined): string | null {
  if (ms == null || !Number.isFinite(ms)) return null
  return ms < 10 ? `${ms.toFixed(1)} ms` : `${Math.round(ms)} ms`
}

/** bytes/s throughput → "412 Mbps" (speed tests read naturally in bits). */
export function formatMbps(bytesPerSec: number | null | undefined): string | null {
  if (bytesPerSec == null || !Number.isFinite(bytesPerSec)) return null
  const mbps = (bytesPerSec * 8) / 1e6
  return mbps >= 100 ? `${Math.round(mbps)} Mbps` : `${mbps.toFixed(1)} Mbps`
}

// ---------- speed-limit values ----------

export type LimitUnit = 'KB/s' | 'MB/s' | 'Mbps'
export const LIMIT_UNITS: LimitUnit[] = ['KB/s', 'MB/s', 'Mbps']

const UNIT_FACTOR: Record<LimitUnit, number> = {
  'KB/s': 1e3,
  'MB/s': 1e6,
  Mbps: 1e6 / 8,
}

export function partsToLimit(value: number, unit: LimitUnit): number {
  return Math.round(value * UNIT_FACTOR[unit])
}

/** Pick the friendliest unit for an existing byte rate. */
export function limitToParts(bytesPerSec: number): { value: number; unit: LimitUnit } {
  if (bytesPerSec >= 1e6) return { value: Number(trim(bytesPerSec / 1e6, 2)), unit: 'MB/s' }
  return { value: Number(trim(bytesPerSec / 1e3, 1)), unit: 'KB/s' }
}

/** "2 MB/s", "512 KB/s" — compact label for caps and presets. */
export function formatLimit(bytesPerSec: number | null | undefined): string {
  if (bytesPerSec == null) return 'Unlimited'
  if (bytesPerSec >= 1e6) return `${trim(bytesPerSec / 1e6, 2)} MB/s`
  if (bytesPerSec >= 1e3) return `${trim(bytesPerSec / 1e3, 1)} KB/s`
  return `${bytesPerSec} B/s`
}

/** GB value helpers for data-usage triggers. */
export type SizeUnit = 'MB' | 'GB'
export function sizeToParts(bytes: number): { value: number; unit: SizeUnit } {
  if (bytes >= 1e9) return { value: Number(trim(bytes / 1e9, 2)), unit: 'GB' }
  return { value: Number(trim(bytes / 1e6, 0)), unit: 'MB' }
}
export function partsToSize(value: number, unit: SizeUnit): number {
  return Math.round(value * (unit === 'GB' ? 1e9 : 1e6))
}

export function formatDuration(secs: number): string {
  if (secs <= 0) return 'immediately'
  if (secs < 60) return `${secs} s`
  if (secs % 3600 === 0) return `${secs / 3600} h`
  if (secs % 60 === 0) return `${secs / 60} min`
  return `${Math.floor(secs / 60)} min ${secs % 60} s`
}
