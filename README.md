# Sandseal

Isolated Docker sandboxes for AI coding agents.

Run Claude Code (and other AI agents) in a secure, containerized environment with fine-grained file access control, custom dependencies, and host networking — without touching your host system.

The CLI is free and works entirely offline. There is no telemetry and no update
check running behind your back — the only commands that touch the network are
`sandseal login` (plus the online features it unlocks) and `sandseal update`.

## Quick start

```bash
curl -fsSL https://sandseal.io/install.sh | bash
```

Then in any project directory:

```bash
sandseal start
```

This builds a sandbox image, mounts your project, and drops you into an isolated shell with the agent installed.

The path argument is optional — without it Sandseal uses the current directory, so
`sandseal start` and `sandseal start .` do the same thing. Pass a path to start a sandbox
for another project: `sandseal start ~/code/other-project`.

Run `sandseal` on its own for an app with tabs — sandboxes, the settings that apply to the
project, templates, your organization, your account. Each item explains what it is and which
command it stands for. Everything runs inside the app — publishing your setup and applying a
template are checklists there, a build's output streams into a pane — except what takes the
terminal: the agent itself, a remote session, pairing.

The installer downloads the binary for your platform, verifies its SHA256, puts it on
your `PATH` and checks that Docker is usable — offering to install it if it is missing.
On macOS that means [Colima](https://github.com/abiosoft/colima) from Homebrew, started at
login, with the `docker compose` and `buildx` plugins; Docker Desktop and OrbStack work too,
and are left alone when present. Re-running it upgrades in place. Linux and macOS are supported natively; on Windows run
it inside WSL2.

```bash
curl -fsSL https://sandseal.io/install.sh | bash -s -- --help

  --version X.Y.Z     install a specific version
  --dir PATH          where the binary goes (default: ~/.local/bin)
  --no-modify-path    do not touch shell rc files
  --with-docker       install Docker without asking
  --no-docker         never install Docker
  --yes               answer every prompt with yes
```

To remove it again:

```bash
curl -fsSL https://sandseal.io/uninstall.sh | bash
```

## Features

- **File access control** — hide secrets (`.env`, credentials) via `/dev/null` mounts, expose only what the agent needs
- **File inclusions** — mount additional host paths into the sandbox
- **Custom dependencies** — install APT packages at build time
- **Hooks** — run scripts at setup, prestart, and on the host before/after the sandbox
- **Host networking** — `network_mode: host` so the agent can reach your local services
- **Workspace mounts** — give the agent read-only (or read-write) access to other directories
- **Service endpoints** — map hostnames to host IPs for database access etc.
- **Docker passthrough** — optionally mount the Docker socket for agents that need it
- **Configuration profiles** — named settings presets (`night`, `review`, `untrusted`) switched per project with `sandseal config set`
- **Persistent agent home** — packages installed by the agent survive restarts
- **Debug mode** — drop into a bash shell instead of the agent CLI with `-d`
- **Concurrent instances** — run multiple sandboxes for the same project

## Configuration

Create `.sandseal/settings.json` in your project (or `~/.sandseal/settings.json` globally). Project settings are merged on top of global settings.

```json
{
  "$schema": "https://sandseal.io/schema/settings.schema.json",
  "files": {
    "exclude": [".env", ".env.*", "secrets/"],
    "include": {
      "/home/user/.ssh/config": "/home/agent/.ssh/config"
    }
  },
  "dependencies": ["postgresql-client", "redis-tools"],
  "environment": {
    "DATABASE_URL": "postgres://localhost:5432/mydb"
  },
  "hooks": {
    "prestart": [{ "script": "npm install" }]
  },
  "container": {
    "memoryLimit": "8g"
  },
  "network": {
    "mode": "host"
  }
}
```

Full schema: [`apps/cli/schema/settings.schema.json`](apps/cli/schema/settings.schema.json)

## Profiles

A profile is a named settings file in `~/.sandseal/profiles/<name>.json`, using the same
schema as `settings.json`. It lands on top of the global and project layers, so you can
switch a whole set of restrictions on and off per project instead of editing one config.

```bash
sandseal config create night                # ~/.sandseal/profiles/night.json
sandseal config edit night                  # open in $EDITOR, validated on save
sandseal config set night                   # activate for this project
sandseal config list                        # available profiles, active one marked *
sandseal config effective                   # merged settings actually used
```

```json
{
  "$schema": "https://sandseal.io/schema/settings.schema.json",
  "description": "unattended runs: no prod secrets, no host network, no docker socket",
  "$replace": ["environment", "files.include"],
  "environment": {},
  "files": { "exclude": [".env.production", "secrets/"] },
  "network": { "mode": "bridge" },
  "docker": { "passthrough": false }
}
```

### Layering

Layers are deep-merged, lowest precedence first:

```
~/.sandseal/settings.json  ->  <parent>/.sandseal/settings.json ...  ->  <project>/.sandseal/settings.json  ->  profile
```

Global carries the machine-wide defaults, every `.sandseal/settings.json` in the
directories above the project adds what a group of repositories shares (farthest first),
the project adds its own specifics, and the profile lands on top — so a project cannot
re-open what a profile closed.

The parent-directory lookup lets you configure a whole folder of repos once — say
`~/development/apps/.sandseal/settings.json` — instead of activating a profile in each.
It stops below `$HOME`, since `~/.sandseal/settings.json` is already the global layer, and
at the first file that sets `"root": true`, like `.editorconfig`. Relative paths in an
inherited file resolve against the project. `sandseal config effective` lists every file
that took part, and `sandseal start` prints each inherited one.

| Value type | Merge behaviour |
|---|---|
| Scalar (`network.mode`) | Higher layer wins |
| Array (`files.exclude`) | Concatenated and deduplicated — exclusions only ever grow |
| Object (`environment`) | Merged key by key; a higher layer adds or overwrites keys |

### Removing inherited values

Merging alone can only add or overwrite keys, never remove one — so an empty
`"environment": {}` in a profile would leave the global secrets untouched. Declare the
paths a layer replaces wholesale:

```json
"$replace": ["environment", "files.include"]
```

Those paths are dropped from the lower layers before the merge, so the layer's own value
wins whole. Any layer may use it, not just profiles. Leave `files.exclude` out of
`$replace` — a profile should only ever hide more, never less.

Paths are dot-separated settings keys, **one per array item** — `["environment",
"files.include"]`, not `["environment, files.include"]`. Every entry is checked against
the schema and an unknown path is a hard error: a path that resolves to nothing would
silently disable the directive and leave the inherited values in place. A single key
inside a free-form map works (`environment.API_TOKEN`), but map keys that themselves
contain dots (the paths under `files.include`) are not addressable — replace the whole map.

The active profile is stored in `<project>/.sandseal/state.json` (add it to `.gitignore` —
it is machine-local). `sandseal config set --global` sets a machine-wide fallback used by
projects that have not picked one. A missing profile is a hard error, never a silent skip.

```
sandseal config list                      List profiles, mark the active one
sandseal config set <name>                Activate a profile for this project
sandseal config set <name> --global       Activate machine-wide (fallback)
sandseal config unset                     Clear the active profile
sandseal config show [name]               Print a profile (default: active)
sandseal config create <name> [--from x]  Create a profile, optionally by copying
sandseal config edit [name]               Open in $EDITOR and validate
sandseal config delete <name>             Delete a profile
sandseal config effective                 Print the merged settings
```

## CLI usage

```
sandseal start [path]        Start a sandbox (default: current directory)
sandseal start -d [path]     Start in debug mode (bash shell)
sandseal start --rebuild     Force rebuild the Docker image
sandseal start --profile x   Use profile x instead of the active one
sandseal start --no-profile  Ignore the active profile for this run
sandseal start --headless -- -p "…"   No TTY/stdin: agent output on stdout, its exit code as ours
sandseal destroy [path]      Destroy sandbox for a project
sandseal destroy --all       Destroy all sandboxes
sandseal status              Show running sandboxes
sandseal gc                  Clean up sandboxes left behind by a killed CLI
sandseal gc --dry-run        Report what gc would clean up
sandseal config <cmd>        Manage configuration profiles (see above)
sandseal config export       Your whole setup (settings, instructions, hook scripts) as one file
sandseal template <cmd>      Browse, apply and publish settings templates
sandseal publish             Pick from your setup and publish it as a template or to an organization
sandseal clipboard-share setup <host>   Paste images from this machine in sandboxes on an SSH remote
sandseal clipboard-share remove <host>  Undo that
sandseal update              Upgrade to the latest release
sandseal update --version X.Y.Z   Install a specific version (also downgrades)
```

`sandseal update` runs the same installer as the `curl | bash` one-liner above,
so it upgrades in place and verifies the download against `SHA256SUMS`.

## How it works

Sandseal generates a Docker Compose configuration on the fly:

1. Builds a sandbox image (Ubuntu 24.04 + agent + your dependencies)
2. Mounts your project directory read-write
3. Hides excluded files via `/dev/null` bind mounts
4. Injects environment variables and runs hooks
5. Starts the agent CLI (or bash in debug mode)
6. Cleans up on exit (SIGINT/SIGTERM handled gracefully)

The agent runs as a non-root user with UID matching your host user, so file permissions work seamlessly.

For the complete inventory — every file Sandseal reads or writes, every Docker resource it
creates, every mount inside the container, and what it deliberately does *not* touch — see
[what Sandseal touches](apps/cli/docs/what-sandseal-touches.md).

## Account and online features

Sandseal needs no account. Everything documented above — the sandbox, file access
control, profiles, hooks, dependencies — runs on your machine and never talks to
sandseal.io.

| Works offline, no account | Requires `sandseal login` |
|---|---|
| `start`, `build`, `destroy`, `status` | `memory` — semantic memory shared across sandboxes |
| `config` and profiles | `connect`, `pair`, `chat` — drive a sandbox from the dashboard |
| file exclusions, inclusions, workspaces | `start --remote` |
| hooks, dependencies, service endpoints | `whoami` |

There is no license key and no usage check. The binary holds no credential until
`sandseal login` writes one, and every call carrying your data sits behind that
credential — so on a machine that never logged in, nothing about your projects
leaves it.

The one command that reaches the network without an account is `sandseal update`,
which fetches the installer and the release from GitHub. It runs when you ask it
to and at no other time: there is no timer, no check at startup, and no ping when
a sandbox starts.

### What the backend adds

Logging in enables the parts that cannot work on a single machine:

- **Memory** — notes are embedded and stored server-side, so an agent in one
  sandbox recalls what an agent in another one learned. Requires a Pro
  subscription.
- **Remote access** — `sandseal connect` bridges a running sandbox to the
  dashboard through a relay, letting you drive the agent from a browser or a
  phone. Terminal traffic is end-to-end encrypted; the relay only ever forwards
  ciphertext.
- **Dashboard** — session history, config sync and team management.

Online features degrade instead of failing. If you are not logged in, hold no
subscription, or sandseal.io is simply unreachable, `sandseal start` reports that
memory is unavailable for the session and carries on — a missing backend never
blocks a sandbox from starting.

## Building from source

```bash
cd apps/cli
cargo build --release
```

The binary is at `apps/cli/target/release/sandseal`.

## Project structure

```
sandseal/
├── apps/cli/             Rust CLI (cargo workspace)
│   ├── crates/
│   │   ├── sandseal/     Main binary
│   │   └── sandseal-protocol/  Shared types
│   ├── agents/           Sandbox image: Dockerfiles, entrypoint, agent installs
│   │   ├── Dockerfile.base
│   │   └── claude/       Claude Code agent
│   ├── schema/           JSON Schema for settings
│   ├── docs/             What Sandseal touches on your machine
│   └── Cargo.toml
└── scripts/              install.sh, uninstall.sh
```

## License

Apache 2.0 — see [LICENSE](LICENSE).
