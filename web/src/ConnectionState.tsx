import type { ConnectionState } from './protocol'

export const stateLabels: Record<ConnectionState, string> = {
  connecting: 'Connecting', ready: 'Connected', reconnecting: 'Reconnecting',
  authentication_required: 'Authentication required', controller_conflict: 'Controller already active',
  controller_lost: 'Control transferred', session_interrupted: 'Session interrupted',
  session_ended: 'Session ended', denied: 'Access revoked or denied',
  detached: 'Detached', unavailable: 'Service unavailable',
}
export function ConnectionStatus({ state }: { state: ConnectionState }) {
  return <span className={'connection ' + state} role="status"><span className="status-dot" />{stateLabels[state]}</span>
}
