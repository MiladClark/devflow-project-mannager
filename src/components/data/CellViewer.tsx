import { useEffect, useMemo, useState } from 'react'
import { Braces, Copy, Eraser, FileText, Binary as BinaryIcon, WrapText } from 'lucide-react'
import type { CellValue } from '../../shared/data'
import { Btn, Dialog, IconBtn, copyText } from './ui'
import { JsonView } from './JsonView'
import { cellRaw, prettyJson, textToCell, validateCell, type ColCat } from './cells'
import { Segmented } from '../network/NetUi'

type Mode = 'text' | 'json' | 'hex'

/**
 * Full value viewer / editor for one cell: JSON pretty view with syntax
 * colours, hex preview for binary, word-wrap toggle, copy, and — in edit
 * mode — a textarea with validation and "Set NULL".
 */
export function CellViewer({
  open,
  onClose,
  column,
  dataType,
  cat,
  value,
  editable,
  nullable,
  onApply,
}: {
  open: boolean
  onClose: () => void
  column: string
  dataType: string | null
  cat: ColCat
  value: CellValue
  editable?: boolean
  nullable?: boolean
  onApply?: (v: CellValue) => void
}) {
  const raw = cellRaw(value)
  const isJson = cat === 'json' || (raw != null && /^\s*[[{]/.test(raw) && prettyJson(raw).ok)
  const isBin = cat === 'binary' || (value != null && typeof value === 'object' && value.$type === 'binary')
  const [mode, setMode] = useState<Mode>(isBin ? 'hex' : isJson ? 'json' : 'text')
  const [wrap, setWrap] = useState(true)
  const [draft, setDraft] = useState(() => (raw != null && isJson ? prettyJson(raw).text : (raw ?? '')))
  const [isNull, setIsNull] = useState(value == null)

  useEffect(() => {
    if (!open) return
    setMode(isBin ? 'hex' : isJson ? 'json' : 'text')
    setDraft(raw != null && isJson ? prettyJson(raw).text : (raw ?? ''))
    setIsNull(value == null)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, value])

  const pretty = useMemo(() => (raw != null && isJson ? prettyJson(raw) : null), [raw, isJson])
  const error = editable && !isNull ? validateCell(draft, cat) : null
  const size = raw == null ? 0 : new Blob([raw]).size

  const modes: { id: Mode; label: React.ReactNode }[] = [
    { id: 'text', label: <span className="flex items-center gap-1"><FileText size={12} />Text</span> },
    ...(isJson ? [{ id: 'json' as Mode, label: <span className="flex items-center gap-1"><Braces size={12} />JSON</span> }] : []),
    ...(isBin ? [{ id: 'hex' as Mode, label: <span className="flex items-center gap-1"><BinaryIcon size={12} />Hex</span> }] : []),
  ]

  return (
    <Dialog
      open={open}
      onClose={onClose}
      width={760}
      title={
        <span className="flex items-center gap-2">
          <span className="font-mono">{column}</span>
          {dataType && <span className="rounded-md bg-panel2 px-1.5 py-0.5 font-mono text-[11px] font-normal text-slate-400">{dataType}</span>}
        </span>
      }
      description={
        <span className="text-xs text-slate-500">
          {isNull && !editable ? 'NULL' : `${(raw ?? '').length.toLocaleString()} characters · ${size.toLocaleString()} bytes`}
        </span>
      }
      footer={
        <>
          <Btn variant="ghost" size="sm" icon={<Copy size={13} />} onClick={() => copyText(editable ? draft : (pretty?.text ?? raw ?? ''), 'Value copied')} disabled={!editable && raw == null}>
            Copy
          </Btn>
          <span className="flex-1" />
          {editable ? (
            <>
              {nullable && (
                <Btn variant="ghost" size="sm" icon={<Eraser size={13} />} onClick={() => setIsNull((n) => !n)} title="Toggle NULL">
                  {isNull ? 'Use a value' : 'Set NULL'}
                </Btn>
              )}
              <Btn variant="secondary" size="sm" onClick={onClose}>
                Cancel
              </Btn>
              <Btn
                variant="primary"
                size="sm"
                disabled={!!error}
                onClick={() => {
                  if (isNull) onApply?.(null)
                  else {
                    // store compact JSON, like most drivers return it
                    const text = cat === 'json' && prettyJson(draft).ok ? JSON.stringify(JSON.parse(draft)) : draft
                    onApply?.(textToCell(text, value, cat))
                  }
                  onClose()
                }}
              >
                Apply
              </Btn>
            </>
          ) : (
            <Btn variant="secondary" size="sm" onClick={onClose}>
              Close
            </Btn>
          )}
        </>
      }
    >
      <div className="mb-2 flex items-center gap-2">
        {modes.length > 1 && !editable && <Segmented size="sm" value={mode} onChange={setMode} options={modes} ariaLabel="View as" />}
        <span className="flex-1" />
        <IconBtn label={wrap ? 'Disable word wrap' : 'Wrap long lines'} active={wrap} size="sm" onClick={() => setWrap((w) => !w)}>
          <WrapText size={14} />
        </IconBtn>
      </div>
      {editable ? (
        <>
          <textarea
            value={isNull ? '' : draft}
            disabled={isNull}
            placeholder={isNull ? 'NULL' : ''}
            onChange={(e) => setDraft(e.target.value)}
            spellCheck={false}
            className={`net-input h-[22rem] w-full resize-none font-mono !text-[12.5px] leading-relaxed ${wrap ? '' : 'whitespace-pre'} ${error ? '!border-rose-500/60' : ''}`}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && (e.ctrlKey || e.metaKey) && !error) {
                e.preventDefault()
                ;(e.currentTarget.closest('[role="dialog"]')?.querySelector('button.bg-accent') as HTMLButtonElement | null)?.click()
              }
            }}
            aria-label={`Value of ${column}`}
          />
          {error && <p className="mt-1.5 text-xs text-rose-400">{error}</p>}
          <p className="mt-1.5 text-[11px] text-slate-500">Ctrl+Enter to apply · the change stays pending until you apply it to the table.</p>
        </>
      ) : raw == null ? (
        <div className="flex h-40 items-center justify-center rounded-xl border border-dashed border-edge font-mono text-sm text-slate-500 italic">NULL</div>
      ) : (
        <div className="max-h-[26rem] overflow-auto rounded-xl border border-edge bg-bg/50 p-3">
          {mode === 'json' && pretty?.ok ? (
            <JsonView text={pretty.text} wrap={wrap} />
          ) : mode === 'hex' ? (
            <HexView text={raw} />
          ) : (
            <pre className={`font-mono text-[12.5px] leading-relaxed text-slate-200 select-text ${wrap ? 'break-words whitespace-pre-wrap' : 'whitespace-pre'}`}>{raw}</pre>
          )}
        </div>
      )}
    </Dialog>
  )
}

/** Hex dump of a 0x… preview (16 bytes per line + ASCII gutter). */
function HexView({ text }: { text: string }) {
  const hex = text.replace(/^0x/i, '').replace(/[^0-9a-f]/gi, '')
  const bytes: number[] = []
  for (let i = 0; i + 1 < hex.length; i += 2) bytes.push(parseInt(hex.slice(i, i + 2), 16))
  if (!bytes.length) return <pre className="font-mono text-xs text-slate-300 select-text">{text}</pre>
  const lines: string[] = []
  for (let i = 0; i < bytes.length; i += 16) {
    const chunk = bytes.slice(i, i + 16)
    const h = chunk.map((b) => b.toString(16).padStart(2, '0')).join(' ').padEnd(47)
    const a = chunk.map((b) => (b >= 32 && b < 127 ? String.fromCharCode(b) : '.')).join('')
    lines.push(`${i.toString(16).padStart(8, '0')}  ${h}  ${a}`)
  }
  return (
    <>
      <pre className="font-mono text-[12px] leading-relaxed text-slate-300 select-text">{lines.join('\n')}</pre>
      {text.endsWith('…') && <p className="mt-2 text-[11px] text-slate-500">Preview — the server sent the first {bytes.length} bytes.</p>}
    </>
  )
}
