import { useState } from 'react'
import { KeyRound, ShieldAlert, ShieldCheck } from 'lucide-react'
import { useRemote, type TrustPrompt } from '../../state/remote'
import { Btn, CopyButton, Dialog } from '../data/ui'
import { hostAddress } from './bits'

/**
 * Host-key verification. First use: show the algorithm + SHA256 fingerprint
 * and explain how to verify it before trusting. A CHANGED key is treated as a
 * possible man-in-the-middle: red warning, old vs new fingerprint, and no
 * one-click trust — replacing the key needs a typed confirmation.
 */
export function HostKeyDialog() {
  const trust = useRemote((s) => s.trust)
  if (!trust) return null
  // keyed per prompt: a new prompt never inherits the previous one's typed confirmation
  return <HostKeyPrompt key={`${trust.host.id}:${trust.key.fingerprint}:${trust.key.changed}`} trust={trust} />
}

function HostKeyPrompt({ trust }: { trust: TrustPrompt }) {
  const answer = useRemote((s) => s.answerTrust)
  const [override, setOverride] = useState(false)
  const [typed, setTyped] = useState('')
  const { host, key } = trust
  const changed = key.changed

  const fingerprintBox = (label: string, fp: string, algo: string | null, tone: 'neutral' | 'old' | 'new') => (
    <div
      className={`rounded-xl border px-3.5 py-3 ${tone === 'new' && changed ? 'border-rose-500/40 bg-rose-500/8' : tone === 'old' ? 'border-edge bg-panel2/60' : 'border-accent/30 bg-accent/6'}`}
    >
      <p className="flex items-center justify-between text-[10.5px] font-semibold tracking-wider text-slate-500 uppercase">
        {label}
        <CopyButton text={fp} label="Copy fingerprint" size={12} />
      </p>
      {algo && <p className="mt-0.5 font-mono text-[11.5px] text-slate-400">{algo}</p>}
      <p className={`mt-1 font-mono text-[13px] leading-relaxed break-all select-text ${tone === 'old' ? 'text-slate-400 line-through decoration-slate-500/60' : 'text-white'}`}>{fp}</p>
    </div>
  )

  if (!changed) {
    return (
      <Dialog
        open
        onClose={() => answer(false)}
        width={540}
        icon={<KeyRound size={17} className="text-accent" />}
        title={`Verify ${host.name}`}
        description={
          <>
            First connection to <span className="font-mono text-slate-200">{hostAddress(host)}</span>. SSH identifies servers by their host key — confirm this is really your server before DevFlow
            remembers it.
          </>
        }
        footer={
          <>
            <Btn variant="secondary" data-autofocus onClick={() => answer(false)}>
              Cancel
            </Btn>
            <Btn variant="primary" icon={<ShieldCheck size={15} />} onClick={() => answer(true)}>
              Trust and connect
            </Btn>
          </>
        }
      >
        {fingerprintBox('Presented host key', key.fingerprint, key.algorithm, 'neutral')}
        <div className="mt-4 space-y-2 text-xs leading-relaxed text-slate-400">
          <p className="font-medium text-slate-300">How to verify</p>
          <ul className="list-disc space-y-1 pl-4">
            <li>
              On the server (from your provider’s web console):{' '}
              <code className="rounded bg-panel2 px-1 py-0.5 font-mono text-[11px] text-slate-200 select-text">ssh-keygen -lf /etc/ssh/ssh_host_{key.algorithm.includes('ed25519') ? 'ed25519' : key.algorithm.includes('ecdsa') ? 'ecdsa' : 'rsa'}_key.pub</code>
            </li>
            <li>Or compare with the fingerprint your hosting provider shows for this machine.</li>
            <li>Only trust it if the SHA256 values match exactly. DevFlow will refuse to connect if the key ever changes.</li>
          </ul>
          {host.auth === 'password' && <p className="text-slate-300">Your password is only sent after you trust this key.</p>}
        </div>
      </Dialog>
    )
  }

  const confirmText = host.host
  return (
    <Dialog
      open
      onClose={() => answer(false)}
      width={600}
      tone="danger"
      icon={<ShieldAlert size={18} className="text-rose-400" />}
      title={`The host key of ${host.name} has changed`}
      description={
        <span className="text-rose-300/90">
          The server at <span className="font-mono">{hostAddress(host)}</span> presented a different key than the one you trusted. Someone could be intercepting the connection (man-in-the-middle),
          or the server was reinstalled. DevFlow did not connect.
        </span>
      }
      footer={
        <>
          <Btn variant="primary" data-autofocus onClick={() => answer(false)}>
            Don’t connect
          </Btn>
          {override && (
            <Btn variant="danger" disabled={typed !== confirmText} onClick={() => answer(true)}>
              Replace trusted key
            </Btn>
          )}
        </>
      }
    >
      <div className="grid gap-2.5">
        {fingerprintBox('Previously trusted', host.hostKeyFingerprint ?? 'unknown', host.hostKeyAlgorithm, 'old')}
        {fingerprintBox('Presented now', key.fingerprint, key.algorithm, 'new')}
      </div>
      <p className="mt-4 text-xs leading-relaxed text-slate-400">
        Ask whoever runs the server whether the host key was rotated, and verify the new fingerprint through a separate channel (provider console,{' '}
        <code className="rounded bg-panel2 px-1 font-mono text-[11px] select-text">ssh-keygen -lf</code> on the machine).
      </p>
      {!override ? (
        <button type="button" onClick={() => setOverride(true)} className="mt-3 text-xs text-slate-500 underline-offset-2 hover:text-slate-300 hover:underline">
          I verified the new key and want to replace the trusted one…
        </button>
      ) : (
        <label className="mt-3 block rounded-xl border border-rose-500/30 bg-rose-500/5 p-3 text-xs text-slate-300">
          Type <span className="rounded bg-panel2 px-1.5 py-0.5 font-mono text-white select-text">{confirmText}</span> to replace the trusted key
          <input value={typed} onChange={(e) => setTyped(e.target.value)} autoFocus spellCheck={false} className="net-input mt-2 w-full font-mono" aria-label={`Type ${confirmText} to confirm`} />
        </label>
      )}
    </Dialog>
  )
}
