import React, { useCallback, useEffect, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import { api, ApiError, live, type ConnectionState, type Me, type Principal, type ServiceStatus, type Session } from './protocol'
import { ConnectionStatus, stateLabels } from './ConnectionState'
import { SessionList } from './SessionList'
import { TerminalView } from './TerminalView'
import './style.css'

function Brand() {
  return <div className="brand"><span className="brand-mark" aria-hidden="true">›<i>_</i></span><span>SuperJar <strong>Terminal</strong></span></div>
}
function SignIn({ onSignIn }: { onSignIn: () => void }) {
  const [key, setKey] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  return <main className="login-screen">
    <div className="login-panel">
      <Brand />
      <h1>Connect to your device</h1>
      <p className="muted">Enter the access key issued by your administrator.</p>
      <form onSubmit={async event => {
        event.preventDefault()
        setBusy(true); setError('')
        try { await api('/login', { method: 'POST', body: { key: key.trim() } }); setKey(''); onSignIn() }
        catch (err) { setError(err instanceof Error ? err.message : 'Unable to sign in.') }
        finally { setBusy(false) }
      }}>
        <label htmlFor="access-key">Access key</label>
        <input id="access-key" type="password" autoComplete="off" autoFocus required value={key} onChange={event => setKey(event.target.value)} />
        {error && <p role="alert" className="error">{error}</p>}
        <button className="primary" disabled={busy}>{busy ? 'Connecting…' : 'Sign in'}</button>
      </form>
      <div className="login-footer"><span className="status-dot" /> Private terminal access</div>
    </div>
  </main>
}
function Modal({ title, children, onClose }: { title: string; children: React.ReactNode; onClose: () => void }) {
  const ref = useRef<HTMLDialogElement>(null)
  useEffect(() => {
    const dialog = ref.current
    dialog?.showModal()
    return () => dialog?.close()
  }, [])
  return <dialog ref={ref} aria-label={title} className="modal" onCancel={e => { e.preventDefault(); onClose() }} onClick={e => { if (e.target === e.currentTarget) onClose() }}>
    <div className="modal-header"><h2>{title}</h2><button className="icon-button" aria-label="Close dialog" onClick={onClose}>×</button></div>{children}
  </dialog>
}
function App() {
  const [me, setMe] = useState<Me | null>(null)
  const [loading, setLoading] = useState(true)
  const [sessions, setSessions] = useState<Session[]>([])
  const [selected, setSelected] = useState<string | null>(null)
  const [attachment, setAttachment] = useState<{ id: string; serial: number; nonce?: string } | null>(null)
  const [connection, setConnection] = useState<ConnectionState>('detached')
  const [error, setError] = useState('')
  const [dialog, setDialog] = useState<'new' | 'terminate' | 'takeover' | 'delete' | 'account' | null>(null)
  const [label, setLabel] = useState('')
  const [busy, setBusy] = useState(false)
  const [service, setService] = useState<ServiceStatus | null>(null)
  const [principals, setPrincipals] = useState<Principal[]>([])
  const [revokeTarget, setRevokeTarget] = useState<Principal | null>(null)
  const [createKey, setCreateKey] = useState('')
  const owner = me?.principal.role === 'owner'
  const current = sessions.find(session => session.id === selected)
  const clearAuth = useCallback(() => {
    setAttachment(null); setConnection('authentication_required'); setSessions([]); setSelected(null); setMe(null); setDialog(null)
  }, [])
  const refresh = useCallback(async () => {
    try { setSessions(await api<Session[]>('/sessions')) }
    catch (err) { if (err instanceof ApiError && err.status === 401) clearAuth(); else setError('Unable to refresh sessions.') }
  }, [clearAuth])
  const load = useCallback(async () => {
    setLoading(true); setError('')
    try {
      const identity = await api<Me>('/me')
      const items = await api<Session[]>('/sessions')
      setMe(identity); setSessions(items); setConnection('detached')
      const last = localStorage.getItem('superjar-last-' + identity.principal.id)
      const previous = items.find(session => session.id === last && live(session) && session.owner_id === identity.principal.id)
      if (previous) { setSelected(previous.id); setAttachment({ id: previous.id, serial: Date.now() }); setConnection('connecting') }
    } catch { clearAuth() }
    finally { setLoading(false) }
  }, [clearAuth])
  useEffect(() => { void load() }, [load])
  useEffect(() => {
    if (!me) return
    const timer = setInterval(() => void refresh(), 5000)
    return () => clearInterval(timer)
  }, [me, refresh])
  useEffect(() => {
    if (current && !live(current) && attachment?.id === current.id) {
      setAttachment(null)
      setConnection(current.state === 'ended' ? 'session_ended' : 'session_interrupted')
    }
  }, [current, attachment])

  function select(id: string) {
    if (!me) return
    const session = sessions.find(item => item.id === id)
    if (!session) return
    if (selected !== id) { setAttachment(null); setError(''); setSelected(id) }
    if (!live(session)) { setConnection(session.state === 'ended' ? 'session_ended' : 'session_interrupted'); return }
    if (session.owner_id === me.principal.id && selected !== id) {
      localStorage.setItem('superjar-last-' + me.principal.id, id)
      setAttachment({ id, serial: Date.now() }); setConnection('connecting')
    } else if (selected !== id) setConnection('detached')
  }
  function detach() {
    setAttachment(null); setConnection('detached')
    if (me) localStorage.removeItem('superjar-last-' + me.principal.id)
    void refresh()
  }
  async function execute(action: () => Promise<void>) {
    setBusy(true); setError('')
    try { await action() }
    catch (err) { if (err instanceof ApiError && err.status === 401) clearAuth(); else setError(err instanceof Error ? err.message : 'Request failed.') }
    finally { setBusy(false) }
  }
  async function account() {
    setDialog('account'); setError('')
    if (owner) await execute(async () => {
      const [status, list] = await Promise.all([api<ServiceStatus>('/status'), api<Principal[]>('/admin/principals')])
      setService(status); setPrincipals(list)
    })
  }
  if (loading) return <main className="login-screen"><Brand /><p role="status" className="muted">Connecting…</p></main>
  if (!me) return <SignIn onSignIn={() => void load()} />

  const controller = current?.controller_name ?? 'None'
  const crossOwner = current && current.owner_id !== me.principal.id
  const canCreate = me.profile_id != null
  const canDelete = current && ['ended', 'interrupted', 'failed'].includes(current.state)
  return <div className="app">
    <header className="topbar"><Brand /><div className="device"><span className="device-led" />{me.device}</div>
      <div className="header-right"><ConnectionStatus state={connection} /><button className="account-button" onClick={() => void account()}><span className="avatar">{me.principal.name.slice(0, 1).toUpperCase()}</span><span>{me.principal.name}</span><span aria-hidden="true" className="chevron">⌄</span></button></div>
    </header>
    <div className="workspace">
      <SessionList sessions={sessions} selected={selected} onSelect={select} canCreate={canCreate} onNew={() => { setLabel(''); setCreateKey(crypto.randomUUID()); setError(''); setDialog('new') }} />
      <main className="main-pane">
        <div className="terminal-toolbar"><div className="terminal-title"><span className="terminal-icon">›_</span><h1>{current?.label ?? 'Terminal'}</h1>{current && <span className="profile">{current.profile_id}</span>}</div>
          <div className="actions">
            {attachment && <button onClick={detach}>Detach</button>}
            {current && live(current) && !attachment && <button className="primary" onClick={() => crossOwner || current.controller ? setDialog('takeover') : (setAttachment({ id: current.id, serial: Date.now() }), setConnection('connecting'))}>{crossOwner || current.controller ? 'Take control' : 'Attach'}</button>}
            {current && live(current) && attachment && connection !== 'ready' && ['controller_conflict', 'controller_lost', 'denied'].includes(connection) && <button onClick={() => setDialog('takeover')}>Take control</button>}
            {current && live(current) && <button className="danger-outline" onClick={() => {setError('');setDialog('terminate')}}>Terminate</button>}
            {canDelete && <button className="danger-outline" onClick={() => {setError('');setDialog('delete')}}>Delete</button>}
          </div>
        </div>
        {error && !dialog && <div className="banner error" role="alert">{error}<button className="icon-button" onClick={() => setError('')} aria-label="Dismiss">×</button></div>}
        <div className="terminal-surface">
          {attachment && <TerminalView key={attachment.serial} id={attachment.id} csrf={me.csrf} nonce={attachment.nonce} onState={setConnection} onAuth={clearAuth} />}
          {!attachment && <div className="empty-terminal"><div className="empty-symbol">›_</div><h2>{current ? current.label : 'Your terminal awaits'}</h2>
            <p>{current ? live(current) ? 'Attach to this session to continue working.' : 'This session can no longer be attached.' : canCreate ? 'Create a session or select one to resume your work.' : 'Select a session to inspect or take control.'}</p>
            {!current && canCreate && <button className="primary" onClick={() => { setLabel(''); setCreateKey(crypto.randomUUID()); setDialog('new') }}>+ New session</button>}
            {current && live(current) && <button onClick={() => crossOwner || current.controller ? setDialog('takeover') : (setAttachment({ id: current.id, serial: Date.now() }), setConnection('connecting'))}>{crossOwner || current.controller ? 'Take control' : 'Attach session'}</button>}
          </div>}
          {attachment && connection !== 'ready' && <div className="terminal-notice" role="status"><span className="status-dot" />{stateLabels[connection]} {connection === 'reconnecting' && '· Work continues on the device'}</div>}
        </div>
      </main>
    </div>
    <footer className="footer"><span><span className="tiny-dot" /> {me.architecture.toUpperCase()} · {me.device}</span><span>Controller: {connection === 'ready' ? me.principal.name : controller}</span><span>Session: {current?.state ?? 'none'}</span></footer>
    {dialog === 'new' && <Modal title="New session" onClose={() => setDialog(null)}>
      <form onSubmit={e => {e.preventDefault();void execute(async () => {
        const created = await api<Session>('/sessions', {method:'POST', csrf:me.csrf, key:createKey, body:{label,profile_id:me.profile_id}})
        setSessions(prev => [created,...prev.filter(s=>s.id!==created.id)]);setSelected(created.id);setAttachment({id:created.id,serial:Date.now()});setConnection('connecting');setDialog(null)
        localStorage.setItem('superjar-last-' + me.principal.id, created.id)
      })}}>
        <label htmlFor="session-label">Session name</label><input id="session-label" maxLength={64} required autoFocus value={label} placeholder={owner ? "owner-shell" : "dot-build"} onChange={e=>{setLabel(e.target.value);setCreateKey(crypto.randomUUID())}} />
        <p className="muted">Profile: {me.profile_id} · {me.device}</p>{error && <p className="error" role="alert">{error}</p>}
        <div className="modal-actions"><button type="button" onClick={()=>setDialog(null)}>Cancel</button><button className="primary" disabled={busy}>Create session</button></div>
      </form>
    </Modal>}
    {(dialog === 'terminate' || dialog === 'takeover' || dialog === 'delete') && current && <Modal title={dialog === 'terminate' ? 'Terminate session?' : dialog === 'delete' ? 'Delete session?' : 'Take control?'} onClose={()=>setDialog(null)}>
      <p>{dialog === 'terminate' ? <>Terminate <strong>{current.label}</strong>? Running work in this terminal may be lost.</> : dialog === 'delete' ? <>Delete <strong>{current.label}</strong> from the session list? Lifecycle audit records will be retained.</> : <>Take control of <strong>{current.label}</strong>? Any existing controller will be disconnected.</>}</p>
      {error && <p className="error" role="alert">{error}</p>}
      <div className="modal-actions"><button onClick={()=>setDialog(null)}>Cancel</button><button className={dialog === 'terminate' || dialog === 'delete' ? 'danger' : 'primary'} disabled={busy} onClick={()=>void execute(async()=>{
        if(dialog==='terminate'){
          await api('/sessions/'+current.id+'/terminate',{method:'POST',csrf:me.csrf,body:{confirm:true}});detach();setConnection('session_ended')
        } else if (dialog === 'delete') {
          await api('/sessions/'+current.id+'/delete',{method:'POST',csrf:me.csrf,body:{confirm:true}})
          setSessions(previous => previous.filter(session => session.id !== current.id))
          setSelected(null);detach()
        } else {
          const reply=await api<{nonce:string}>('/sessions/'+current.id+'/takeover',{method:'POST',csrf:me.csrf,body:{confirm:true}})
          setAttachment({id:current.id,serial:Date.now(),nonce:reply.nonce});setConnection('connecting')
        }
        setDialog(null);void refresh()
      })}>{dialog === 'terminate' ? 'Terminate session' : dialog === 'delete' ? 'Delete session' : 'Take control'}</button></div>
    </Modal>}
    {dialog === 'account' && <Modal title="Account" onClose={()=>{setDialog(null);setRevokeTarget(null)}}>
      <div className="account-details"><span className="avatar large">{me.principal.name[0]?.toUpperCase()}</span><div><strong>{me.principal.name}</strong><p className="muted">{owner?'Owner':'Dot'} · {me.device}</p></div></div>
      {owner && <><h3>Service status</h3>{service && <dl className="details"><dt>Dot worker</dt><dd>{service.worker_healthy?'Healthy':'Unavailable'}</dd>{service.owner_worker_healthy !== null && <><dt>Owner worker</dt><dd>{service.owner_worker_healthy?'Healthy':'Unavailable'}</dd></>}<dt>Version</dt><dd>{service.version}</dd><dt>Uptime</dt><dd>{Math.floor(service.uptime_seconds/60)} min</dd><dt>Controllers</dt><dd>{service.writers}</dd></dl>}
        <h3>Enrolled principals</h3>{principals.map(p=><div className="principal-row" key={p.id}><span>{p.name}<small>{p.role} · {p.revoked?'Revoked':'Active'}</small></span>{p.id!==me.principal.id&&!p.revoked&&<button className="danger-outline" onClick={()=>setRevokeTarget(p)}>Revoke</button>}</div>)}
        {revokeTarget&&<div className="confirm-inline"><p>Revoke {revokeTarget.name}'s access? Their workload will continue.</p><button onClick={()=>setRevokeTarget(null)}>Cancel</button> <button className="danger" disabled={busy} onClick={()=>void execute(async()=>{await api('/admin/principals/'+revokeTarget.id+'/revoke',{method:'POST',csrf:me.csrf,body:{confirm:true}});setPrincipals(await api('/admin/principals'));setRevokeTarget(null)})}>Confirm revocation</button></div>}</>}
      {error&&<p role="alert" className="error">{error}</p>}
      <div className="modal-actions"><button onClick={()=>void execute(async()=>{await api('/logout',{method:'POST',csrf:me.csrf});clearAuth()})}>Sign out</button></div>
    </Modal>}
  </div>
}

createRoot(document.getElementById('root')!).render(<App />)
