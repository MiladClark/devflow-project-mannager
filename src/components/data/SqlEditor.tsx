/**
 * CodeMirror 6 SQL editor (lazy-loaded — keeps CodeMirror out of the main
 * bundle). Dialect-aware highlighting, schema-aware autocompletion from the
 * Explorer tree, Ctrl+Enter / Ctrl+Shift+Enter run keys and an error marker at
 * the server-reported position. Colours come from the theme tokens.
 */
import { forwardRef, useEffect, useImperativeHandle, useRef } from 'react'
import { basicSetup } from 'codemirror'
import { EditorView, keymap, Decoration, placeholder as cmPlaceholder, tooltips, type DecorationSet } from '@codemirror/view'
import { Compartment, EditorState, Prec, StateEffect, StateField } from '@codemirror/state'
import { indentWithTab } from '@codemirror/commands'
import { HighlightStyle, syntaxHighlighting } from '@codemirror/language'
import { MariaSQL, MySQL, PostgreSQL, SQLite, StandardSQL, sql, type SQLNamespace } from '@codemirror/lang-sql'
import { tags as t } from '@lezer/highlight'
import type { DbEngine } from '../../shared/data'

export interface SqlEditorHandle {
  focus(): void
  getValue(): string
  /** current selection text + its start offset (empty when nothing is selected) */
  getSelection(): { text: string; from: number }
  /** statement under the caret (between semicolons) + its offset */
  getCurrentStatement(): { text: string; from: number }
  insert(text: string): void
  setValue(text: string): void
  /** underline the token at an absolute 0-based offset; null clears */
  markError(pos: number | null): void
}

const setErrorEffect = StateEffect.define<number | null>()
const errorField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(deco, tr) {
    deco = deco.map(tr.changes)
    for (const e of tr.effects) {
      if (!e.is(setErrorEffect)) continue
      if (e.value == null) return Decoration.none
      const doc = tr.state.doc
      const pos = Math.max(0, Math.min(doc.length, e.value))
      const line = doc.lineAt(pos)
      // underline to the end of the word at the error position (at least one char)
      const rest = doc.sliceString(pos, line.to)
      const len = Math.max(1, rest.match(/^[\w."`$]+/)?.[0].length ?? 1)
      const to = Math.min(line.to, pos + len)
      const decos = [Decoration.line({ class: 'cm-sql-error-line' }).range(line.from)]
      if (to > pos) decos.push(Decoration.mark({ class: 'cm-sql-error' }).range(pos, to))
      return Decoration.set(decos, true)
    }
    // typing clears the marker
    return tr.docChanged ? Decoration.none : deco
  },
  provide: (f) => EditorView.decorations.from(f),
})

const highlight = HighlightStyle.define([
  { tag: [t.keyword, t.operatorKeyword, t.modifier], color: 'var(--color-accent)', fontWeight: '600' },
  { tag: [t.typeName, t.standard(t.name)], color: 'var(--cell-json)' },
  { tag: [t.string, t.special(t.string)], color: 'var(--cell-bool-t)' },
  { tag: [t.number, t.bool, t.null], color: 'var(--cell-num)' },
  { tag: [t.comment, t.lineComment, t.blockComment], color: 'var(--color-slate-500)', fontStyle: 'italic' },
  { tag: [t.operator, t.punctuation, t.bracket], color: 'var(--color-slate-400)' },
  { tag: [t.special(t.name), t.quote], color: 'var(--cell-date)' },
  { tag: [t.function(t.variableName), t.function(t.name)], color: 'var(--cell-date)' },
  { tag: t.propertyName, color: 'var(--color-slate-200)' },
])

const theme = EditorView.theme({
  '&': { color: 'var(--color-slate-200)', backgroundColor: 'transparent', height: '100%' },
  '.cm-content': { caretColor: 'var(--color-accent)', padding: '10px 0' },
  '.cm-cursor, .cm-dropCursor': { borderLeftColor: 'var(--color-accent)', borderLeftWidth: '2px' },
  '&.cm-focused .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection': {
    backgroundColor: 'color-mix(in srgb, var(--color-accent) 26%, transparent) !important',
  },
  '.cm-gutters': { backgroundColor: 'transparent', color: 'var(--color-slate-600)', border: 'none', borderRight: '1px solid var(--color-edge)' },
  '.cm-lineNumbers .cm-gutterElement': { padding: '0 10px 0 14px', minWidth: '2.6rem' },
  '.cm-activeLineGutter': { backgroundColor: 'transparent', color: 'var(--color-slate-300)' },
  '.cm-activeLine': { backgroundColor: 'color-mix(in srgb, var(--color-edge) 26%, transparent)' },
  '.cm-foldGutter .cm-gutterElement': { color: 'var(--color-slate-500)' },
  '.cm-matchingBracket, &.cm-focused .cm-matchingBracket': {
    backgroundColor: 'color-mix(in srgb, var(--color-accent) 20%, transparent)',
    outline: '1px solid color-mix(in srgb, var(--color-accent) 45%, transparent)',
    color: 'inherit',
  },
  '.cm-selectionMatch': { backgroundColor: 'color-mix(in srgb, var(--color-accent) 12%, transparent)' },
  '.cm-searchMatch': { backgroundColor: 'color-mix(in srgb, #f59e0b 30%, transparent)', outline: '1px solid color-mix(in srgb, #f59e0b 55%, transparent)' },
  '.cm-searchMatch.cm-searchMatch-selected': { backgroundColor: 'color-mix(in srgb, #f59e0b 50%, transparent)' },
  '.cm-panels': { backgroundColor: 'var(--color-panel2)', color: 'var(--color-slate-300)' },
  '.cm-panels.cm-panels-bottom': { borderTop: '1px solid var(--color-edge)' },
  '.cm-panel input, .cm-panel button': { fontSize: '12px' },
  '.cm-textfield': { backgroundColor: 'var(--color-bg)', border: '1px solid var(--color-edge)', borderRadius: '6px', color: 'var(--color-slate-200)' },
  '.cm-button': { backgroundImage: 'none', backgroundColor: 'var(--color-panel)', border: '1px solid var(--color-edge)', borderRadius: '6px', color: 'var(--color-slate-300)' },
  '.cm-placeholder': { color: 'var(--color-slate-500)', fontStyle: 'italic' },
  '.cm-sql-error': {
    textDecoration: 'underline wavy var(--color-rose-400)',
    textUnderlineOffset: '3px',
    backgroundColor: 'color-mix(in srgb, var(--color-rose-400) 14%, transparent)',
    borderRadius: '2px',
  },
  '.cm-sql-error-line': { backgroundColor: 'color-mix(in srgb, var(--color-rose-400) 7%, transparent)' },
  '.cm-tooltip': {
    backgroundColor: 'var(--chart-tip-bg)',
    border: '1px solid var(--color-edge)',
    borderRadius: '10px',
    color: 'var(--color-slate-200)',
    boxShadow: '0 16px 40px -12px rgba(0,0,0,0.45)',
    overflow: 'hidden',
    backdropFilter: 'blur(22px) saturate(160%)',
  },
  '.cm-tooltip-autocomplete > ul': { fontFamily: '"Cascadia Mono", Consolas, monospace', fontSize: '12px', maxHeight: '16rem' },
  '.cm-tooltip-autocomplete > ul > li': { padding: '3px 10px 3px 6px', lineHeight: '1.5' },
  '.cm-tooltip-autocomplete > ul > li[aria-selected]': { backgroundColor: 'color-mix(in srgb, var(--color-accent) 22%, transparent)', color: 'var(--color-white)' },
  '.cm-completionDetail': { color: 'var(--color-slate-500)', fontStyle: 'normal', marginLeft: '8px' },
  '.cm-completionMatchedText': { textDecoration: 'none', color: 'var(--color-accent)', fontWeight: '600' },
  '.cm-completionIcon': { opacity: '0.7' },
})

/**
 * Completion tooltips render outside the editor (escaping the page's
 * transformed / glass ancestors) into one fixed, zero-size host so CodeMirror's
 * tooltip container can never extend the document's scroll height.
 */
function tooltipHost(): HTMLElement {
  let host = document.getElementById('dx-cm-tooltips')
  if (!host) {
    host = document.createElement('div')
    host.id = 'dx-cm-tooltips'
    host.style.cssText = 'position:fixed;top:0;left:0;width:0;height:0;overflow:visible;z-index:95'
    document.body.appendChild(host)
  }
  return host
}

function dialectFor(engine: DbEngine | null | undefined) {
  switch (engine) {
    case 'postgres':
      return PostgreSQL
    case 'mysql':
      return MySQL
    case 'mariadb':
      return MariaSQL
    case 'sqlite':
      return SQLite
    default:
      return StandardSQL
  }
}

function language(engine: DbEngine | null | undefined, schema: SQLNamespace | undefined, defaultSchema: string | undefined) {
  return sql({ dialect: dialectFor(engine), schema, defaultSchema, upperCaseKeywords: true })
}

/** Statement around `pos` (split on top-level semicolons, ignoring quotes/comments). */
function statementAt(doc: string, pos: number): { text: string; from: number } {
  const bounds: number[] = [0]
  let quote: string | null = null
  let line = false
  for (let i = 0; i < doc.length; i++) {
    const ch = doc[i]
    if (line) {
      if (ch === '\n') line = false
      continue
    }
    if (quote) {
      if (ch === quote) quote = null
      continue
    }
    if (ch === '-' && doc[i + 1] === '-') line = true
    else if (ch === "'" || ch === '"' || ch === '`') quote = ch
    else if (ch === ';') bounds.push(i + 1)
  }
  bounds.push(doc.length + 1)
  for (let i = 0; i < bounds.length - 1; i++) {
    const a = bounds[i]
    const b = bounds[i + 1]
    if (pos >= a && pos < b) {
      const raw = doc.slice(a, Math.min(b, doc.length))
      // caret right after a ';' with only whitespace after → the previous statement
      if (!raw.trim() && i > 0) return statementAt(doc, a - 1)
      const lead = raw.length - raw.trimStart().length
      return { text: raw.trim().replace(/;$/, ''), from: a + lead }
    }
  }
  return { text: doc.trim(), from: doc.length - doc.trimStart().length }
}

export const SqlEditor = forwardRef<
  SqlEditorHandle,
  {
    value: string
    onChange?: (v: string) => void
    engine?: DbEngine | null
    schema?: SQLNamespace
    defaultSchema?: string
    readOnly?: boolean
    placeholder?: string
    onRun?: () => void
    onRunSelection?: () => void
    onSave?: () => void
    autoFocus?: boolean
    className?: string
  }
>(function SqlEditor(props, ref) {
  const host = useRef<HTMLDivElement>(null)
  const view = useRef<EditorView | null>(null)
  const langC = useRef(new Compartment())
  const roC = useRef(new Compartment())
  const cbs = useRef(props)
  cbs.current = props

  useEffect(() => {
    if (!host.current) return
    const v = new EditorView({
      parent: host.current,
      state: EditorState.create({
        doc: props.value,
        extensions: [
          Prec.highest(
            keymap.of([
              {
                key: 'Mod-Enter',
                run: () => {
                  cbs.current.onRun?.()
                  return true
                },
              },
              {
                key: 'Shift-Mod-Enter',
                run: () => {
                  cbs.current.onRunSelection?.()
                  return true
                },
              },
              {
                key: 'Mod-s',
                run: () => {
                  cbs.current.onSave?.()
                  return !!cbs.current.onSave
                },
              },
            ]),
          ),
          basicSetup,
          keymap.of([indentWithTab]),
          tooltips({ parent: tooltipHost() }),
          langC.current.of(language(props.engine, props.schema, props.defaultSchema)),
          roC.current.of([EditorState.readOnly.of(!!props.readOnly), EditorView.editable.of(!props.readOnly)]),
          syntaxHighlighting(highlight),
          theme,
          errorField,
          EditorView.lineWrapping,
          ...(props.placeholder ? [cmPlaceholder(props.placeholder)] : []),
          EditorView.updateListener.of((u) => {
            if (u.docChanged) cbs.current.onChange?.(u.state.doc.toString())
          }),
          EditorView.contentAttributes.of({ 'aria-label': props.readOnly ? 'SQL (read-only)' : 'SQL editor', spellcheck: 'false' }),
        ],
      }),
    })
    view.current = v
    if (props.autoFocus) setTimeout(() => v.focus(), 30)
    return () => {
      v.destroy()
      view.current = null
    }
    // the editor is created once; props are pushed through compartments below
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [])

  // external value changes (history / snippet load) — only when they differ
  useEffect(() => {
    const v = view.current
    if (!v) return
    const cur = v.state.doc.toString()
    if (cur !== props.value) v.dispatch({ changes: { from: 0, to: cur.length, insert: props.value } })
  }, [props.value])

  useEffect(() => {
    view.current?.dispatch({ effects: langC.current.reconfigure(language(props.engine, props.schema, props.defaultSchema)) })
  }, [props.engine, props.schema, props.defaultSchema])

  useEffect(() => {
    view.current?.dispatch({ effects: roC.current.reconfigure([EditorState.readOnly.of(!!props.readOnly), EditorView.editable.of(!props.readOnly)]) })
  }, [props.readOnly])

  useImperativeHandle(
    ref,
    () => ({
      focus: () => view.current?.focus(),
      getValue: () => view.current?.state.doc.toString() ?? '',
      getSelection: () => {
        const v = view.current
        if (!v) return { text: '', from: 0 }
        const r = v.state.selection.main
        return { text: v.state.sliceDoc(r.from, r.to), from: r.from }
      },
      getCurrentStatement: () => {
        const v = view.current
        if (!v) return { text: '', from: 0 }
        return statementAt(v.state.doc.toString(), v.state.selection.main.head)
      },
      insert: (text) => {
        const v = view.current
        if (!v) return
        const r = v.state.selection.main
        v.dispatch({ changes: { from: r.from, to: r.to, insert: text }, selection: { anchor: r.from + text.length } })
        v.focus()
      },
      setValue: (text) => {
        const v = view.current
        if (!v) return
        v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: text } })
      },
      markError: (pos) => {
        const v = view.current
        if (!v) return
        const effects = [setErrorEffect.of(pos)]
        if (pos != null) {
          const p = Math.max(0, Math.min(v.state.doc.length, pos))
          v.dispatch({ effects: [...effects, EditorView.scrollIntoView(p, { y: 'center' })], selection: { anchor: p } })
        } else v.dispatch({ effects })
      },
    }),
    [],
  )

  return <div ref={host} className={`dx-cm ${props.className ?? ''}`} />
})

export default SqlEditor
