---
name: sandseal
description: How to change the configuration of the Sandseal sandbox you are running inside — settings.json layers and merge order, profiles, $replace, hiding and exposing files, extra host directories, reaching services on the host, system packages, hooks, env vars, which slice of memory the sandbox reads and writes, and which command applies each change. Use whenever the sandbox blocks or lacks something: a missing tool or package, a file you cannot read (often a secret), a database or port you cannot reach, a directory outside the project, an environment variable, an out-of-memory build, notes filed under the wrong project or missing from recall, or when the user says "add it to the sandbox config", "why can't I see X", "let me reach Y", "settings.json", "sandseal profile".
---

# Configuring the sandbox you run in

You are an agent inside a Sandseal sandbox: a Docker container with this project mounted at
its real host path. The isolation you notice — files that are empty, ports that do not
answer, directories that do not exist — is deliberate and configurable.

## What you can and cannot do

**You can** edit `.sandseal/settings.json` in the project. It is inside the mounted project
directory, so writes land on the host and persist.

**You cannot:**

- **Apply the change.** There is no `sandseal` binary in the container. Configuration takes
  effect when the sandbox is started again, which only the user can do from the host.
- **Change the machine-wide config.** `~/.sandseal/settings.json` *is* mounted here, but
  read-only, so you can read it to explain your own environment. Profiles
  (`~/.sandseal/profiles/`), the active-profile state and settings inherited from directories
  above the project are **not** visible at all. When the behaviour you see is not explained by
  the project file plus the global one, one of those is the likely reason — say so and ask the
  user to run `sandseal config effective` (it lists every file that took part) rather than
  guessing.
- **Read excluded files.** A file that is empty or missing may be excluded on purpose (see
  below). Do not "fix" that by removing the exclusion.

So the shape of every answer is: **write the config, then tell the user exactly which
command to run.** Never claim a change is active.

## Where configuration comes from

Layers, deep-merged bottom-up:

```
organization defaults              the floor, if the project belongs to an organization
        ↓                          (invisible to you)
~/.sandseal/settings.json          machine-wide default   (mounted here read-only)
        ↓
<parent>/.sandseal/settings.json   every directory between $HOME and the project,
        ↓                          farthest first          (invisible to you)
<project>/.sandseal/settings.json  this project           (you can edit this)
        ↓
~/.sandseal/profiles/<name>.json   active profile, if any (invisible to you)
        ↓
organization enforced              wins over everything   (invisible to you)
```

Parent directories are how a group of repositories shares config: settings written once in
`~/development/apps/.sandseal/settings.json` reach every repo under it. The lookup stops below
`$HOME` (the global file is never read twice) and at a file that sets `"root": true` — put
that in the project's own file to ignore everything above it. Relative paths in an inherited
file resolve against the project, not against the directory the file lives in.

Merge rules: objects merge recursively, **arrays concatenate and de-duplicate**, scalars from
the higher layer win. So a profile's `files.exclude` is *added* to the project's, while
`network.mode` replaces it.

**The profile is a ceiling, not a suggestion.** It sits on top precisely so a project cannot
re-open what a profile closed (`docker.passthrough`, `network.mode`). If a setting you wrote
appears to have no effect, an active profile is the first thing to suspect — and the right
response is to tell the user, not to work around it.

**An organization's enforced layer is above even the profile.** A project whose git remote
matches one of an organization's patterns (the user is a member; an admin set the patterns in
the dashboard) gets that organization's defaults at the bottom and its enforced settings on
top — its values win, its lists are added to. You cannot change it from inside the sandbox and
neither can the project: tell the user, who can see it with `sandseal org status` and ask the
organization's admins.

## Instructions for the agent: `instructions.md`

Beside each settings.json can sit an `instructions.md`: `~/.sandseal/`, every parent directory
the settings lookup visits, and `<project>/.sandseal/`. Sandseal joins all of them, most general
first, and passes the result into your system prompt at start — that is the "Sandseal
instructions" block you may see. Layers add up; none replaces another, and `"root": true` stops
the parent lookup for these files too. An organization's instructions come last, as the
"From organization … (enforced)" block, and win over the others. You can edit the project's `.sandseal/instructions.md`;
like settings, a change applies from the **next** `sandseal start`.

## Removing an inherited value: `$replace`

Merging can only add or overwrite a key, never remove one — `"environment": {}` leaves
inherited variables in place. To replace a subtree wholesale, list its path:

```json
{
  "$replace": ["environment", "files.include"],
  "environment": { "ONLY_THIS": "1" }
}
```

Listed paths are deleted from the accumulator *before* the merge, so this layer's value wins
whole. Rules that matter:

- **One path per array item.** `["environment, files"]` is a single unknown path, not two.
- An unknown path is a **hard error**, not a warning — a typo that silently disabled the
  directive would leave inherited secrets exposed.
- Paths are dotted schema keys. A node with free-form keys (like `environment`) swallows the
  rest of the path, so `environment.API_TOKEN` works; keys containing dots cannot be
  addressed individually — replace the whole map.

## Settings reference

Everything below is the complete surface. The file is validated against a JSON schema and an
unknown key is an error, so do not invent fields.

### `files.exclude` — hide paths from the agent

```json
{ "files": { "exclude": [".env", ".env.*", "secrets/**", "*.pem"] } }
```

Excluded paths are masked inside the container (an empty file or missing directory). This is
the mechanism that keeps credentials away from an agent. If you need a *value* from a secret
file, ask the user for it — do not remove the exclusion to read it.

### `files.include` — mount extra host paths in

```json
{ "files": { "include": { "~/.aws/credentials": "~/.aws/credentials", "/etc/hosts": "/etc/hosts" } } }
```

Maps host path → path inside the sandbox. Use for a config or credential the task genuinely
needs. Prefer the narrowest path (one file, not the whole home directory).

### `workspace` — see another project

```json
{ "workspace": { "dir": "~/development", "readwrite": false } }
```

Mounts one host directory so you can read across projects. Read-only unless
`readwrite: true`. Ask before requesting write access to code outside this project.

### `dependencies` — system packages in the image

```json
{ "dependencies": ["postgresql-client", "imagemagick", "ripgrep"] }
```

Installed when the image is built, so this **needs a rebuild** (below). For a one-off tool
you may simply `sudo apt-get install` it in the running container — but it is lost when the
sandbox is recreated, so put anything the project needs here.

### `network` — reaching things outside

Default is `bridge`: you have internet access, but **not** the host's `localhost`. So a
database running on the host is unreachable by default.

```json
{ "network": { "services": { "db.local": "host-gateway:5432" } } }
```

`services` maps a hostname you can then use (`db.local:5432`) to a target, and generates
`extra_hosts`. **Prefer this over host mode**: it opens exactly one service.

```json
{ "network": { "mode": "host" } }
```

Host mode shares the host's whole network namespace — every local service, the local
network, and on a cloud host the metadata endpoint. Only suggest it when a task genuinely
cannot work otherwise, and say plainly what it opens.

### `environment` — variables in the container

```json
{ "environment": { "NODE_ENV": "development", "RUST_LOG": "debug" } }
```

Do not put secrets here: the file is usually committed. Use `files.include` for a credential
file, or have the user pass it another way.

### `container` — resources and base image

```json
{ "container": { "memoryLimit": "8g", "memorySwapLimit": "8g", "baseImage": "ubuntu:24.04" } }
```

Reach for `memoryLimit` when a build dies with an out-of-memory or a bare "killed".
`baseImage` needs a rebuild.

`aptMirror` replaces the archive packages are installed from:

```json
{ "container": { "aptMirror": "http://cz.archive.ubuntu.com/ubuntu" } }
```

Reach for it when a build crawls at the `apt-get install` step. `ubuntu:24.04` points at
`archive.ubuntu.com`, a global pool some networks reach at a fraction of a country mirror's
speed — a build that should take minutes then takes hours and looks like it hung. Check with
`curl -o /dev/null -w '%{speed_download} B/s\n' http://archive.ubuntu.com/ubuntu/dists/noble/main/binary-amd64/Packages.gz`
against the same path on a country mirror; a large gap is the answer. Needs a rebuild.

### `hooks` — scripts around the lifecycle

**Every `script` is a PATH to a script file, never a shell command.** An inline command is
taken as a filename, the hook is skipped with a warning, and nothing runs — a mistake that
looks like the hook working until you check. Relative paths resolve against the project.

```json
{
  "hooks": {
    "setup": { "script": ".sandseal/hooks/setup.sh" },
    "prestart": [{ "script": ".sandseal/hooks/wait-for-db.sh" }],
    "setupHost": [{ "script": ".sandseal/hooks/start-services.sh" }],
    "cleanupHost": [{ "script": ".sandseal/hooks/stop-services.sh" }]
  }
}
```

So to run `pnpm install` at build time, write it into a file and point the hook at it:

```bash
printf '#!/usr/bin/env bash\nset -e\npnpm install --frozen-lockfile\n' > .sandseal/hooks/setup.sh
chmod +x .sandseal/hooks/setup.sh
```

| Hook | Runs | Where |
|---|---|---|
| `setup` | at image build | in the image (needs a rebuild) |
| `prestart` | before the agent starts, every start | in the container |
| `setupHost` | before the container starts | **on the host** |
| `cleanupHost` | after the container stops | **on the host** |

`setupHost` and `cleanupHost` execute on the user's machine outside the sandbox. Treat them
as a request for host access: propose, explain, and let the user decide.

### `docker.passthrough` — Docker socket

```json
{ "docker": { "passthrough": true } }
```

Gives the container the host's Docker socket, which is effectively root on the host. Do not
enable it to work around a smaller problem. A profile may forbid it outright.

### `memory.scope` — which slice of memory this sandbox uses

```json
{ "memory": { "scope": { "project": "popitchiweb", "crossProject": true } } }
```

Notes are filed under a project name, which defaults to the name of the directory the sandbox
was started in. Set `project` when that guess is wrong — a sandbox opened over several projects
otherwise files everything under the parent directory's name, and the same project opened from
a different directory lands in a slice that cannot see the first one. Letters, digits, dot,
underscore and hyphen only; a name outside that set is rejected at validation.

`crossProject` decides what recall reads, not what it writes. Left at its default (`true`),
searches cover the whole memory space, so notes written from other projects stay reachable. Set
it to `false` to keep recall inside this project. Notes are always written under this sandbox's
project either way, so attribution survives regardless.

Both keys live under `memory.scope`, not directly under `memory` — the rest of the memory
settings arrive alongside `scope`, not inside it.

### `gc.onStart` — cleaning up abandoned sandboxes

```json
{ "gc": { "onStart": false } }
```

A sandbox is torn down when its CLI exits, including when the terminal that runs it is closed.
What that cannot cover is `kill -9` or a machine losing power, so by default `sandseal start`
first sweeps: any sandbox whose CLI is gone is taken down, along with containers from sessions
that already ended. Set `onStart` to `false` to skip that sweep.

**A sandbox someone is using is never swept, whatever this is set to.** A running CLI holds a
lock on its instance record in `~/.sandseal/instances/`, and locked records are skipped — that
is a lock the kernel releases only when the process really is gone. Containers without the
`sandseal.project_name` label are outside the sweep entirely, so nothing else on the machine is
at risk.

Turn it off only if you deliberately keep sandboxes running with no CLI attached. `sandseal gc`
(and `sandseal gc --dry-run`) work either way.

### `terminal.title` — naming the terminal window

```json
{ "terminal": { "title": false } }
```

By default `sandseal start` names the window it was started from `<project>·<instance>`, plus
`[profile]` when one is active, and puts that in front of whatever title the agent sets — so a
Claude Code topic shows up as `myrepo·a7f79d ▸ ✳ fixing the parser`. With several sandboxes
open that prefix is what tells the windows apart; the instance id is there because more than
one session over the same repo is the case that makes people rename windows by hand.

Under tmux or screen the same title also goes out as DCS passthrough, since the agent cannot
detect a multiplexer (`TMUX` exists only outside the container) and a bare OSC would be
swallowed. A multiplexer that does not allow passthrough discards it silently.

Set `title` to `false` to leave the window title entirely to the agent. If the title never
changes at all, the terminal is dropping it rather than sandseal: tmux needs
`set-option -g allow-rename on`, and Windows Terminal ignores titles when the profile sets
`"suppressApplicationTitle": true` or when the tab was renamed by hand.

### `clipboard.enabled` — pasting images from the host

```json
{ "clipboard": { "enabled": false } }
```

By default the sandbox can read the host clipboard, which is what makes pasting an image
into the agent (Ctrl+V) work. There is no display inside the container for Claude Code's
`xclip` to talk to, so the CLI serves the clipboard over a socket in the instance tmp dir (on a
macOS host: a loopback TCP port reached as `host.docker.internal`, guarded by a token in
`SANDSEAL_CLIPBOARD_TOKEN`) and `/usr/local/bin/xclip` in the container is a stand-in that
forwards the requests to it. Only
the bytes asked for cross into the sandbox — not the display, not the Windows drive on WSL.
Read-only: `xclip -i` (copying out of the sandbox) is not bridged.

Set `enabled` to `false` where the clipboard may hold secrets the sandbox must not see. The
bridge answers whenever the sandbox asks, not only when the user pastes, so an agent could
read a password sitting on the clipboard. If image paste does nothing with the bridge on,
check `xclip -selection clipboard -t TARGETS -o` inside the sandbox: it lists what the host
clipboard currently offers, and exits 1 with a message when the bridge is not reachable.
Over SSH the host clipboard is the remote's, not the one in front of the user: they need
`sandseal clipboard-share setup <host>` run once on their own machine, then a reconnect.

## Which command applies the change

| Changed | Needed |
|---|---|
| `dependencies`, `hooks.setup`, `container.baseImage`, `container.aptMirror` | `sandseal start --rebuild` (or `sandseal build` then `sandseal start`) |
| everything else | next `sandseal start` |

Useful commands to hand the user, all run **on the host**:

| Command | Purpose |
|---|---|
| `sandseal config effective` | the merged result of all layers — the answer to "why is this happening" |
| `sandseal org status` | which organization's settings apply to this project, and what they set |
| `sandseal publish` | pick settings, instructions and hook scripts from every layer and publish them as a template or into an organization's configuration |
| `sandseal config export --out f` | the whole setup as one bundle file, for `sandseal publish --from f` |
| `sandseal config list` | profiles and which one is active |
| `sandseal config show [name]` | one profile's contents |
| `sandseal config set <name>` / `create` / `edit` / `delete` | manage profiles |
| `sandseal start --profile <name>` / `--no-profile` | override the active profile for one run |
| `sandseal build [path]` | rebuild the image without starting |
| `sandseal destroy` | remove this project's sandbox |
| `sandseal gc` / `--dry-run` | clean up sandboxes left behind by a killed CLI |

Failures are loud on purpose: a missing profile aborts the start rather than silently
dropping its restrictions, and an unknown `$replace` path is an error.

## How to answer a configuration request

1. Name the cause. "The host Postgres is unreachable because the sandbox uses bridge
   networking" beats "let me add a setting".
2. Write the smallest change into `.sandseal/settings.json` that fixes it — one service, not
   host mode; one file, not the home directory.
3. Say whether a rebuild is needed, and give the exact command.
4. If a security default is in the way (`files.exclude`, `network.mode`,
   `docker.passthrough`), explain the trade-off and let the user choose. Do not quietly
   widen access, and do not remove an exclusion in order to read a secret.

### Worked examples

**"The app can't reach my local database."**

```json
{ "network": { "services": { "db.local": "host-gateway:5432" } } }
```

Then: connect to `db.local:5432`, and `sandseal start` to apply. No rebuild.

**"`psql` isn't installed."**

```json
{ "dependencies": ["postgresql-client"] }
```

Then: `sandseal start --rebuild`. For right now, `sudo apt-get install -y postgresql-client`
works but is lost when the sandbox is recreated.

**"`.env` is empty."**

That is `files.exclude` working as intended — the sandbox hides secrets from the agent. Ask
for the specific value you need, or have the user mount a narrower file via `files.include`.
Do not remove the exclusion.

**"Builds keep getting killed."**

```json
{ "container": { "memoryLimit": "8g", "memorySwapLimit": "8g" } }
```

Then: `sandseal start`. No rebuild — but check the host has the RAM.
