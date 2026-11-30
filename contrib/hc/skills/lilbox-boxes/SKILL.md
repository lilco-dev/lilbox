---
name: lilbox-boxes
description: Clean up lilbox box-agent sessions — hc terminals running agents inside lilbox microVMs (templates lilbox-agent / lilbox-remote) and the boxes behind them. Use when asked to clean up, reap, or tidy box terminals or boxes, when a box-agent session ends, or when stale hd-* boxes/terminals accumulate.
---

# lilbox box-agents: lifecycle and cleanup

A box-agent is an hc terminal started from the `lilbox-agent` template (box on
the local KVM host) or `lilbox-remote` (box on an SSH gateway host). Each is
backed by a lilbox microVM named `hd-<slug>-<6 hex>`, derived from the
directory the terminal was started in. Killing the terminal only detaches —
the box keeps running (and billing RAM) until stopped or removed.

## Map terminals to boxes

- `hc ls --json` — box-agent terminals carry `"template":"lilbox-agent"` or
  `"lilbox-remote"`; `cwd` is the directory the box is keyed to.
- `hc templates --json` — each template's `command:` shows its config:
  `LILBOX_SSH_HOST` (gateway `user@host`; absent = local boxes),
  `LILBOX_IMAGE`, `LILBOX_AGENT_CMD`.
- List boxes: local → `lilbox ls`; gateway → `ssh <LILBOX_SSH_HOST> ls`.
  Gateway boxes belong to the gateway user — you only ever see that user's
  inventory through the gateway, which is the point.

## Cleanup procedure

1. **Scope.** Only reap terminals you spawned or the user named. Never kill
   terminals or boxes belonging to other sessions, people, or machines.
2. **Check state.** `hc get <t> --json`. Finished, `done`, or `error`
   terminals are safe to reap. `working` or `blocked` — ask the user first.
3. **End the terminal, then the box**, in that order:
   - `hc kill <t>` ends the attach (the box keeps running);
     `hc rm <t>` clears the finished terminal.
   - Box: local `lilbox stop <box>` / `lilbox rm <box>`; gateway
     `ssh <host> stop <box>` / `ssh <host> rm <box>`.
4. **Remote boxes may hold the only copy of the work.** They have no
   `/workspace` mount — agents clone inside the box. Before any `rm`, check
   for uncommitted or unpushed work:
   `ssh <host> "ssh <box> -- sh -c 'cd <repo> && git status --porcelain && git log --branches --not --remotes --oneline'"`
   — or ask the user. When unsure, `stop` (pauses, keeps all state) instead
   of `rm` (destroys box and home volume).

## Sweeping stale state

- Finished box-agent terminals:
  `hc ls --all --json`, then `hc rm <t>` for finished entries with a
  `lilbox-agent`/`lilbox-remote` template.
- Orphan boxes: names in `lilbox ls` / `ssh <host> ls` that no live terminal
  maps to. Stop them, or ask before removing (see rule 4).
- `lilbox gc` reaps TTL-expired boxes on hosts you run it on.

## Never

- Never `hc server stop`, never kill terminals you didn't create, never
  `lilbox rm` a box whose agent is mid-task.
- Never remove a remote box without the unpushed-work check or the user's
  explicit say-so.
