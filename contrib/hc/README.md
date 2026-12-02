# lilbox template for herdr-core (hc)

[herdr-core](https://herdr.dev) (`hc`) runs coding agents in daemon-owned
terminals and reads their state from OSC 7501 self-reports. lilbox's attach
bridge passes those escapes through byte-transparently, so an agent running
inside a microVM is a first-class hc citizen — real `working` / `blocked` /
`done` states, turn counting, `hc wait` gating — with no plugin and no
screen-scraping. This directory replaces the retired `contrib/herdr` plugin.

## Install

```bash
lilbox hc install                                       # local flavor
lilbox hc install --remote-host lilbox@<box-host>       # + remote flavor
lilbox hc install --remote-host lilbox@<box-host> \
  --image ghcr.io/boldsoftware/exeuntu --agent pi       # pi in an exeuntu box
```

`--image` and `--agent` bake `LILBOX_IMAGE` / `LILBOX_AGENT_CMD` into the
templates' command lines. [exeuntu](https://github.com/boldsoftware/exeuntu)
(exe.dev's base image) ships pi, claude, codex, and opencode preinstalled,
which skips the remote flavor's runtime agent install entirely. `--tailnet`
bakes `LILBOX_TAILNET=1` into the remote template so new boxes join the
tailnet as their own nodes to reach tailnet-only services. Traffic over a
box's tailnet interface bypasses microsandbox credential substitution. For
private model gateways, use the box host's route with `MODEL_GATEWAY_PRIVATE=1`
instead of joining the guest for auth; see the [model gateway setup](../../README.md#model-gateway-shared-model--mcp-auth-for-boxes).

Then, from any directory you want to box up:

```bash
hc run lilbox-agent "fix the failing tests"    # box on this host (needs KVM)
hc run lilbox-remote "fix the failing tests"   # box on the gateway host
```

Both flavors share one entrypoint (`bin/lilbox-hc-agent`), switched by
`LILBOX_SSH_HOST`: unset boots locally with `lilbox agent`; set boots over the
[lilbox SSH gateway](../../README.md#remote-provisioning-over-ssh-lilbox-gateway)
with plain `ssh` — no local KVM or lilbox install needed, so any machine with
gateway access can drive box-agents. Note the gateway's boxes belong to the
gateway user on that host, not to your login there.

## How it works

`hc run lilbox-agent [task]` starts the installed entrypoint
(`bin/lilbox-hc-agent`) in a terminal with the current directory as its cwd,
then pastes the task into its stdin. The entrypoint:

1. Derives the box name from the canonical path: `hd-<slug>-<6 hex of
   sha256(path)>`. Same scheme as the retired herdr plugin, so old boxes are
   reused rather than orphaned; the hash keeps same-basename worktrees from
   colliding.
2. Boots an exeuntu box if it's missing (`lilbox agent <agent> --prepare
   --workspace <path>`), starts it if it's stopped, and recreates it if its
   record is stale (`gone`). The directory is bind-mounted at `/workspace`.
3. `lilbox attach <box> -- ...` — a raw PTY
   bridge, so the agent's OSC 7501 escapes reach the hc core and the pasted
   task reaches the agent.

The remote flavor swaps those steps for gateway calls: `ssh $LILBOX_SSH_HOST
new/ls/start/rm` for lifecycle, an agent-presence probe (installing claude if
it's the agent and missing; other agents must ship in the image), and
`ssh -tt $LILBOX_SSH_HOST "attach <box> -- ..."` for the PTY. Remote boxes have no `/workspace` mount — the agent works on a
checkout inside the box (clone it there, exe.dev-style). Agent auth: with a
[`model-gateway.env`](../../README.md#model-gateway-shared-model--mcp-auth-for-boxes) on
the box host (for the gateway flavor: in the gateway user's config dir), pi
starts pre-authenticated against your model gateway; otherwise `/login`
once per box (it persists in the home volume).

The box stays up between runs; `lilbox stop <box>` when you're done.

## Configuration

Environment variables, read by the entrypoint at run time:

| Var | Default | Meaning |
|---|---|---|
| `LILBOX_BIN` | `lilbox` | path to the lilbox binary (local flavor) |
| `LILBOX_AGENT_CMD` | `claude` | agent exec'd inside the box |
| `LILBOX_IMAGE` | pinned exeuntu template | image for newly created boxes |
| `LILBOX_SSH_HOST` | unset | gateway target (`user@host`); set = remote flavor (baked into the `lilbox-remote` template at install time) |
| `LILBOX_TAILNET` | unset | non-empty = create remote boxes with `new --tailnet` (baked as `LILBOX_TAILNET=1` by `lilbox hc install --tailnet`) |
| `LILBOX_AGENT_SECRET_ENVS` | unset | whitespace-separated `VAR=HOST` API-key bindings for newly created local boxes |

Requires `jq` (box status lookup). `lilbox hc install` must be re-run after
upgrading lilbox to pick up entrypoint changes. Existing boxes keep their
original image; the selected executable must already exist inside them.
For OAuth or subscription auth, log in inside the box; host logins aren't
copied. For API keys, set e.g.
`LILBOX_AGENT_SECRET_ENVS=OPENAI_API_KEY=api.openai.com` and provide
`OPENAI_API_KEY` from your secret store in the **hc daemon's** environment.
The configuration contains only the variable name and provider hostname, never
the key. Existing boxes keep their bindings; use a new workspace box to change
them. Keep the referenced variables available to hc when it restarts a box.

## Files

- `bin/lilbox-hc-agent` — the entrypoint. Review copy of what `lilbox hc
  install` embeds; `tests/hc_template.rs` pins the installed copy to this one.
- `templates/lilbox-agent.md` / `templates/lilbox-remote.md` — the templates
  as installed (the installer rewrites `command:` with the installed
  entrypoint's absolute path and, for the remote flavor, the gateway host).
- `skills/lilbox-boxes/SKILL.md` — a pi skill teaching box-agent lifecycle and
  safe cleanup (terminal ↔ box mapping, stop-vs-rm, the unpushed-work check
  for remote boxes). Installed to `~/.pi/agent/skills/` so every pi session
  knows how to reap stale box terminals and boxes.
