import { useEffect, useState } from 'react'
import { Filter, Plus, X } from 'lucide-react'
import type { FilterOp, RowFilter } from '../../shared/data'
import type { GridColumn } from './DataGrid'
import { Btn, IconBtn } from './ui'

export const OP_LABEL: Record<FilterOp, string> = {
  eq: '=',
  neq: '≠',
  lt: '<',
  lte: '≤',
  gt: '>',
  gte: '≥',
  like: 'LIKE',
  ilike: 'ILIKE',
  isNull: 'IS NULL',
  notNull: 'IS NOT NULL',
  in: 'IN',
}

const OP_HINT: Partial<Record<FilterOp, string>> = {
  like: 'case-sensitive, % and _ wildcards',
  ilike: 'case-insensitive, % and _ wildcards',
  in: 'comma-separated values',
}

const ALL_OPS: FilterOp[] = ['eq', 'neq', 'lt', 'lte', 'gt', 'gte', 'like', 'ilike', 'in', 'isNull', 'notNull']

export function opsFor(col: GridColumn | undefined): FilterOp[] {
  if (!col) return ALL_OPS
  if (col.cat === 'bool') return ['eq', 'neq', 'isNull', 'notNull']
  if (col.cat === 'number' || col.cat === 'date') return ['eq', 'neq', 'lt', 'lte', 'gt', 'gte', 'in', 'isNull', 'notNull']
  if (col.cat === 'binary') return ['isNull', 'notNull']
  return ALL_OPS
}

export const needsValue = (op: FilterOp) => op !== 'isNull' && op !== 'notNull'

export function describeFilter(f: RowFilter): string {
  return `${f.column} ${OP_LABEL[f.op]}${needsValue(f.op) ? ` ${f.op === 'in' ? `(${f.value ?? ''})` : (f.value ?? '')}` : ''}`
}

/** Filter builder: AND-ed conditions on columns (FilterOp list), applied server-side. */
export function FilterBar({ columns, value, onApply, onClose }: { columns: GridColumn[]; value: RowFilter[]; onApply: (f: RowFilter[]) => void; onClose: () => void }) {
  const blank = (): RowFilter => ({ column: columns[0]?.name ?? '', op: 'eq', value: '' })
  const [draft, setDraft] = useState<RowFilter[]>(value.length ? value : [blank()])
  useEffect(() => setDraft(value.length ? value : [blank()]), [value]) // eslint-disable-line react-hooks/exhaustive-deps

  const patch = (i: number, p: Partial<RowFilter>) => setDraft((d) => d.map((f, j) => (j === i ? { ...f, ...p } : f)))
  const valid = draft.filter((f) => f.column && (!needsValue(f.op) || (f.value ?? '').trim() !== ''))

  return (
    <div className="border-b border-edge bg-panel2/40 px-3 py-2.5" onKeyDown={(e) => e.key === 'Escape' && onClose()}>
      <div className="flex flex-col gap-1.5">
        {draft.map((f, i) => {
          const col = columns.find((c) => c.name === f.column)
          const ops = opsFor(col)
          return (
            <div key={i} className="flex flex-wrap items-center gap-1.5">
              <span className="w-10 text-right text-[11px] font-semibold text-slate-500 uppercase">{i === 0 ? 'Where' : 'and'}</span>
              <select
                value={f.column}
                onChange={(e) => {
                  const c = columns.find((x) => x.name === e.target.value)
                  patch(i, { column: e.target.value, op: opsFor(c).includes(f.op) ? f.op : opsFor(c)[0] })
                }}
                className="net-select !h-8 !py-0 !text-xs"
                aria-label="Column"
              >
                {columns.map((c) => (
                  <option key={c.name} value={c.name}>
                    {c.name}
                  </option>
                ))}
              </select>
              <select value={f.op} onChange={(e) => patch(i, { op: e.target.value as FilterOp })} className="net-select !h-8 !py-0 !text-xs" aria-label="Operator" title={OP_HINT[f.op]}>
                {ops.map((o) => (
                  <option key={o} value={o}>
                    {OP_LABEL[o]}
                  </option>
                ))}
              </select>
              {needsValue(f.op) &&
                (col?.cat === 'bool' ? (
                  <select value={f.value ?? ''} onChange={(e) => patch(i, { value: e.target.value })} className="net-select !h-8 !py-0 !text-xs" aria-label="Value">
                    <option value="">choose…</option>
                    <option value="true">true</option>
                    <option value="false">false</option>
                  </select>
                ) : (
                  <input
                    value={f.value ?? ''}
                    onChange={(e) => patch(i, { value: e.target.value })}
                    onKeyDown={(e) => e.key === 'Enter' && onApply(valid)}
                    placeholder={f.op === 'in' ? 'a, b, c' : f.op === 'like' || f.op === 'ilike' ? '%text%' : 'value'}
                    className="net-input !h-8 w-56 !py-0 font-mono !text-xs"
                    aria-label="Value"
                    autoFocus={i === draft.length - 1}
                    spellCheck={false}
                  />
                ))}
              <IconBtn label="Remove condition" size="sm" tone="danger" onClick={() => setDraft((d) => (d.length > 1 ? d.filter((_, j) => j !== i) : [blank()]))}>
                <X size={13} />
              </IconBtn>
            </div>
          )
        })}
      </div>
      <div className="mt-2 flex items-center gap-2 pl-11.5">
        <Btn variant="ghost" size="xs" icon={<Plus size={12} />} onClick={() => setDraft((d) => [...d, blank()])}>
          Add condition
        </Btn>
        <span className="flex-1" />
        {value.length > 0 && (
          <Btn variant="ghost" size="xs" onClick={() => onApply([])}>
            Clear all
          </Btn>
        )}
        <Btn variant="secondary" size="xs" onClick={onClose}>
          Close
        </Btn>
        <Btn variant="primary" size="xs" icon={<Filter size={12} />} onClick={() => onApply(valid)}>
          Apply {valid.length ? `(${valid.length})` : ''}
        </Btn>
      </div>
    </div>
  )
}
