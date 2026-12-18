import { useEffect, useRef } from 'react'
import { Terminal } from '@xterm/xterm'
import { FitAddon } from '@xterm/addon-fit'
import '@xterm/xterm/css/xterm.css'
import { api, ApiError, type ConnectionState } from './protocol'

export function TerminalView({ id, csrf, nonce, onState, onAuth }: {
  id: string; csrf: string; nonce?: string; onState: (s: ConnectionState) => void; onAuth: () => void
}) {
  const host = useRef<HTMLDivElement>(null)
  const stateRef = useRef(onState)
  const authRef = useRef(onAuth)
  stateRef.current = onState
  authRef.current = onAuth

  useEffect(() => {
    const element = host.current
    if (!element) return
    const terminal = new Terminal({
      theme: { background: '#101214', foreground: '#dce3df', cursor: '#83e1b1', selectionBackground: '#375d4c' },
      fontFamily: '"SFMono-Regular", Consolas, "Liberation Mono", monospace',
      fontSize: 14, lineHeight: 1.25, cursorBlink: true, scrollback: 3000,
      allowProposedApi: false, linkHandler: { activate: () => {} },
      disableStdin: true,
    })
    const fit = new FitAddon()
    terminal.loadAddon(fit)
    terminal.open(element)
    terminal.parser.registerOscHandler(52, () => true)
    fit.fit()
    let closed = false
    let socket: WebSocket | undefined
    let timer: ReturnType<typeof setTimeout> | undefined
    let attempts = 0
    let ready = false
    let pendingOutput = 0
    let proof = nonce
    let stop = false
    const abort = new AbortController()
    const encoder = new TextEncoder()

    const dimensions = () => ({ cols: Math.max(1, Math.min(500, terminal.cols)), rows: Math.max(1, Math.min(500, terminal.rows)) })
    const update = (state: ConnectionState) => {
      if (closed) return
      ready = state === 'ready'
      terminal.options.disableStdin = !ready
      stateRef.current(state)
    }
    function sendInput(data: Uint8Array) {
      if (!ready || socket?.readyState !== WebSocket.OPEN) return
      if (socket.bufferedAmount + data.byteLength > 256 * 1024) { socket.close(); return }
      for (let offset = 0; offset < data.length; offset += 65536) socket.send(data.slice(offset, offset + 65536))
    }
    const input = terminal.onData(data => sendInput(encoder.encode(data)))
    const binary = terminal.onBinary(data => sendInput(Uint8Array.from(data, char => char.charCodeAt(0))))
    const resize = new ResizeObserver(() => {
      fit.fit()
      if (ready && socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify({ type: 'resize', ...dimensions() }))
    })
    resize.observe(element)

    function retry() {
      if (closed || stop || timer !== undefined) return
      update('reconnecting')
      const seconds = Math.min(30, 2 ** attempts++)
      timer = setTimeout(() => { timer = undefined; void connect() }, seconds * (0.85 + Math.random() * 0.3) * 1000)
    }
    async function connect() {
      if (closed || stop) return
      update(attempts ? 'reconnecting' : 'connecting')
      try {
        const attach = proof ? { nonce: proof } : await api<{ nonce: string }>('/sessions/' + id + '/attach', { method: 'POST', csrf, signal: abort.signal })
        proof = undefined
        if (closed) return
        const url = new URL('/api/v1/sessions/' + id + '/terminal', window.location.href)
        url.protocol = url.protocol === 'https:' ? 'wss:' : 'ws:'
        const ws = new WebSocket(url, 'superjar-terminal.v1')
        socket = ws
        ws.binaryType = 'arraybuffer'
        ws.onopen = () => {
          if (!closed) ws.send(JSON.stringify({ type: 'attach', nonce: attach.nonce, ...dimensions() }))
        }
        ws.onmessage = event => {
          if (closed || socket !== ws) return
          if (typeof event.data !== 'string') {
            if (ready) {
              const bytes = new Uint8Array(event.data)
              if (pendingOutput + bytes.byteLength > 1024 * 1024) { ws.close(); return }
              pendingOutput += bytes.byteLength
              terminal.write(bytes, () => { pendingOutput -= bytes.byteLength })
            }
            return
          }
          const message = JSON.parse(event.data)
          if (message.type !== 'status') return
          if (message.state === 'ready') {
            terminal.reset()
            update('ready')
            attempts = 0
            terminal.focus()
          } else {
            stop = true
            update(message.state as ConnectionState)
            if (message.state === 'authentication_required') authRef.current()
          }
        }
        ws.onclose = event => {
          if (closed || socket !== ws) return
          ready = false
          if (stop) return
          if (event.code === 1008) { stop = true; update('denied'); return }
          retry()
        }
        ws.onerror = () => { if (ws.readyState < WebSocket.CLOSING) ws.close() }
      } catch (error) {
        if (closed) return
        if (error instanceof ApiError && [401, 403, 404, 409].includes(error.status)) {
          stop = true
          update(error.status === 401 ? 'authentication_required' : error.status === 409 ? 'controller_conflict' : error.status === 404 ? 'session_interrupted' : 'denied')
          if (error.status === 401) authRef.current()
        } else retry()
      }
    }
    void connect()
    return () => {
      closed = true
      ready = false
      abort.abort()
      clearTimeout(timer)
      socket?.close()
      resize.disconnect()
      input.dispose()
      binary.dispose()
      terminal.dispose()
    }
  }, [id, csrf, nonce])

  return <div className="terminal-host" ref={host} aria-label="Interactive terminal" />
}
