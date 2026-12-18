export type Principal = { id: string; name: string; role: 'owner' | 'dot'; revoked: boolean }
export type Session = {
  id: string; owner_id: string; label: string; profile_id: string;
  state: 'creating' | 'running' | 'detached' | 'ended' | 'interrupted' | 'failed';
  created_at: number; last_attached_at: number | null; ended_at: number | null;
  controller: string | null; controller_name: string | null;
}
export type Me = { principal: Principal; csrf: string; device: string; architecture: string; profile_id: string | null }
export type ServiceStatus = { version: string; device: string; architecture: string; uptime_seconds: number; worker_healthy: boolean; owner_worker_healthy: boolean | null; writers: number }
export type ConnectionState = 'connecting' | 'ready' | 'reconnecting' | 'authentication_required' | 'controller_conflict' | 'controller_lost' | 'session_interrupted' | 'session_ended' | 'denied' | 'detached' | 'unavailable'

export class ApiError extends Error {
  constructor(public status: number, public code: string, message: string) { super(message) }
}

export async function api<T>(path: string, options: { method?: string; body?: unknown; csrf?: string; key?: string; signal?: AbortSignal } = {}): Promise<T> {
  const headers: Record<string, string> = {}
  if (options.body !== undefined) headers['Content-Type'] = 'application/json'
  if (options.csrf) headers['X-CSRF-Token'] = options.csrf
  if (options.key) headers['Idempotency-Key'] = options.key
  const result = await fetch('/api/v1' + path, {
    method: options.method ?? 'GET', headers, credentials: 'same-origin',
    body: options.body === undefined ? undefined : JSON.stringify(options.body), signal: options.signal,
  })
  if (!result.ok) {
    const data = await result.json().catch(() => ({}))
    throw new ApiError(result.status, data.error?.code ?? 'unavailable', data.error?.message ?? 'Request failed.')
  }
  if (result.status === 204 || result.status === 202) return undefined as T
  return result.json()
}

export const live = (session: Session) => ['running', 'detached'].includes(session.state)
