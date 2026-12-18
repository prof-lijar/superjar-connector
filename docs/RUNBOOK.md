# Operations and recovery

- Inspect service health via `curl http://127.0.0.1:8080/healthz`, systemd status, and the authenticated owner account panel. Review journald for service failures.
- Browser disconnect: attach again after valid authentication. Tmux redraws the current screen. A running workload remains independent of the browser connection.
- Web daemon failure: restart only `superjar-terminal.service`. Both independent workers continue. The database reconciles live tmux IDs periodically.
- Lost/revoked credentials: use the administrative local recovery path to list, revoke, or rotate identities. Rotation invalidates old web sessions. Use secure delivery of replacement credentials.
- Reboot or missing tmux session: reconciliation marks previous sessions interrupted. Start a fresh session and resume from durable workspace state.
- Deletion hides an ended, interrupted or failed session from the list, retaining audit and idempotency metadata. Termination kills the target tmux session. Processes that intentionally daemonize or escape its process scope require separate operator handling.
- Tunnel failure: restore the authorized route using the provider's administration interface, or use approved local SSH recovery.
- Use SQLite's backup API or a consistent offline backup for metadata. Secure the database, config, and backups as authentication data. No terminal transcripts are included.

The enabled Owner profile runs as the existing jar administrator. Owner's shell uses the current sudo policy; Dot's worker stays restricted. Restart either worker only in an approved maintenance window for that profile.

Example credential management.

```sh
sudo -u superjar-terminal /opt/superjar-terminal/current/terminal-server principals
sudo -u superjar-terminal /opt/superjar-terminal/current/terminal-server revoke PRINCIPAL_UUID
sudo -u superjar-terminal /opt/superjar-terminal/current/terminal-server rotate PRINCIPAL_UUID --days 7
```

Audit rows expire after the configured retention period; inspect the protected database as the service account or administrator. Do not add terminal content to audit logs.
