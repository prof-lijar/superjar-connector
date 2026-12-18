import type { Session } from './protocol'

const labels: Record<Session['state'], string> = {
  creating: 'Preparing', running: 'Running', detached: 'Detached',
  ended: 'Ended', interrupted: 'Interrupted', failed: 'Failed',
}

export function SessionList({ sessions, selected, onSelect, onNew, canCreate }: {
  sessions: Session[]; selected: string | null; onSelect: (id: string) => void; onNew: () => void; canCreate: boolean
}) {
  return <aside className="sidebar">
    <div className="sidebar-heading"><h2>Sessions</h2><span className="count">{sessions.length}</span></div>
    {canCreate && <button className="new-session" onClick={onNew}><span className="plus">+</span> New session</button>}
    <div className="session-list">
      {sessions.length === 0 && <p className="muted empty-list">No sessions yet.</p>}
      {sessions.map(session => <button key={session.id} className={'session-item' + (selected === session.id ? ' selected' : '')} onClick={() => onSelect(session.id)}>
        <span className="terminal-icon" aria-hidden="true">›_</span>
        <span className="session-text"><strong>{session.label}</strong><small>{labels[session.state]}{session.controller_name && " · " + session.controller_name}</small></span>
        <span className={'session-dot ' + session.state} aria-label={labels[session.state]} />
      </button>)}
    </div>
    <div className="sidebar-bottom"><span className="lock-icon" aria-hidden="true">◈</span><div>Private device<small>Authorized access only</small></div></div>
  </aside>
}
