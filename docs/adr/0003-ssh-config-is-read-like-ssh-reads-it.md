# 3. `~/.ssh/config` is read the way `ssh` reads it — silently, only to fill blanks

Date: 2026-09-03 · Status: accepted

## Context

Users type a `Host` alias from their ssh config into the tunnel address and
expect its `HostName`, `User`, `Port` and `IdentityFile` to apply (issue #120).
The `~/.ssh` directory is sensitive, and the question was whether an app should
read it at all, and whether to ask first.

## Decision

Read it, without a setting and without a prompt, under the same discipline the
app already applies to `~/.ssh/known_hosts`: read-only, never modified, and only
what the user's own configuration implies. This is what every SSH client does
and what the file exists for. What is *not* silent is the effect: form values
always win over the file, only blank fields are filled, and the diagnostics SSH
stage lists every value the file contributed, so a `Host *` `IdentityFile` or a
`HostName` rewrite can be seen when something behaves unexpectedly.

Scope: `Host` patterns with globs and negation, first value wins, `Match`
skipped, `Include` not followed, `ProxyJump` chains up to 4 hops (with
`ProxyJump none` disabling inheritance). Each hop in a chain is resolved
against `~/.ssh/config` independently (`HostName`, `User`, `Port`,
`IdentityFile`), and every hop's host key is verified against `known_hosts`
and the user prompt before forwarding to the next hop. An `IdentityFile` the
client cannot use as a file (encrypted without a passphrase, unreadable) falls
back to the agent instead of failing — the agent served it before the file was
read. Nothing resolved is persisted; the file is re-read on every connect.

## Consequences

- The sandboxed (App Store) build has no home directory and simply reads
  nothing — the same silent degradation as known_hosts there.
- Documentation states the behaviour, as it does for known_hosts.

## Amendment 2026-12 — multi-hop `ProxyJump` chains (up to 4 hops)

`ssh_jump` and `~/.ssh/config` `ProxyJump` now accept comma-separated
`[user@]host[:port][,...]` chains up to `MAX_SSH_HOPS` (4 hops) as well as
`ProxyJump none` (case-insensitive, which stops inheritance from later `Host *`
blocks and disables jumping when set in the form). Each hop resolves its own
`HostName`, `User`, `Port`, and `IdentityFile` from `~/.ssh/config`, verifies
its host key individually, and keeps its intermediate SSH handle alive inside
`SshSession` until the tunneled connection drops. Circular `ProxyJump` loops
and chains longer than 4 hops are rejected before dialing.
