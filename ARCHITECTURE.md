# Sunset Launcher — Architecture

How the launcher in [PLAN.md](PLAN.md) is built. PLAN.md says *what* it does;
this file says how the pieces fit.

## Principles

- **Intent and state are separate files.** Each instance has a spec the user
  edits (`instance.toml`, what they want) and a lock the launcher writes
  (`instance.lock`, what is actually installed and why), like `Cargo.toml` and
  `Cargo.lock`.
- **Resolving is a pure function.** Deciding what an instance should run is
  `resolve(spec, lock, catalog) -> Plan`, with no I/O. All the rules in
  PLAN.md (tracking latest, suspending, cascading, packs falling behind) live
  there and are tested without a network.
- **Applying is atomic.** A plan is carried out by downloading into the store
  first, then swapping in the new lock in one rename. A failure or a crash
  before that leaves the instance exactly as it was.
- **Synchronous, with worker threads.** `ossteam-ui` has no async runtime
  (PLAN.md, GUI), so neither does the core. Blocking HTTP runs on a worker
  pool; progress goes out as events.
- **The game isn't assumed to be Java.** Launching goes through a `Runtime`
  trait so Rust rewrites of Minecraft can be added later (see
  [Rust rewrites](#rust-rewrites)).

## Crates

One Cargo workspace. Rust 1.98.1 and edition 2024, matching OSSteam (PLAN.md,
GUI). Every crate is `GPL-2.0-or-later`. Crates are split where there's a real
boundary: something that can be tested on its own, a separate external API, or
a dependency that only some of the tree needs.

| Crate | Does | Depends on (ours) |
|---|---|---|
| `sunset-types` | Ids, hashes, version and policy types, errors. No I/O. | — |
| `sunset-net` | Blocking HTTP (`ureq`), the download pool: parallel downloads, retries, hash checks, progress events | types |
| `sunset-mojang` | Version manifest, version JSON, library rules, asset indexes, Java runtime manifest | types, net |
| `sunset-auth` | Microsoft → Xbox Live → XSTS → Minecraft auth, device-code flow, refresh, token storage | types, net |
| `sunset-modrinth` | Modrinth API v2 client | types, net |
| `sunset-curseforge` | CurseForge API client, Murmur2 fingerprints, build-time key | types, net |
| `sunset-loader` | Loader installs as version-JSON patches: Fabric (v0.1), NeoForge (1.0) | types, net, mojang |
| `sunset-store` | The hash-addressed file store, reading mod metadata out of jars (`fabric.mod.json`, `neoforge.mods.toml`) | types |
| `sunset-pack` | Reading `.mrpack` and CurseForge pack zips into one pack model | types, store |
| `sunset-resolve` | `resolve()`: catalog snapshot + spec + lock → plan. Pure. | types |
| `sunset-instance` | `instance.toml` and `instance.lock`, worlds, backups, the downgrade guard, assembling `mods/` | types, store |
| `sunset-launch` | The `Runtime` trait; the Java runtime: JRE install, classpath, arguments, spawning, logs | types, net, mojang, loader |
| `sunset-core` | Ties it together: jobs, the update state machine, events | all of the above |
| `sunset-cli` | `sunset` binary: commands over `sunset-core` | core |
| `sunset-gui` | `sunset-gui` binary on `ossteam-ui` (v0.2) | core, `ossteam-ui` |

`sunset-resolve` depends only on `sunset-types` on purpose: it sees the world
through a `Catalog` trait (below) and never touches the network, files or the
clock.

## Storage

Directories come from the platform convention (XDG on Linux, `%APPDATA%` on
Windows, `~/Library/Application Support` on macOS). Everything sits under one
data root so hard links work between the store and instances.

```
<data>/
  store/sha512/ab/cdef…          every mod, pack file and resource pack, stored once
  meta/                          cached manifests and API responses, with fetch times
  mojang/libraries/              shared, in Mojang's layout
  mojang/assets/                 shared asset objects and indexes
  runtimes/java/<component>/     Mojang-provided JREs
  instances/<id>/
    instance.toml                spec (user-edited)
    instance.lock                state (launcher-written)
    game/                        the game directory: saves, config, resourcepacks…
      mods/                      assembled at launch, never the source of truth
  backups/<instance>/<world>/<timestamp>.tar.zst
<config>/settings.toml           launcher settings (CurseForge key override, paths…)
```

Tokens don't go in files: they go in the OS keyring (Secret Service, Windows
Credential Manager, macOS Keychain).

### Assembling `mods/`

Before each launch, `sunset-instance` makes `game/mods/` match the lock:

1. Remove the files the previous lock put there (the lock records them).
2. Hard-link every active mod from the store; copy when hard links fail (a
   different file system, or a file system without them).
3. Files in `mods/` that no lock put there are the user's. They're imported
   into the user group as `source = "local"` and stay where they are, so
   dropping a jar in by hand keeps working.

## Data model

### `instance.toml`

```toml
format = 1
name = "Vanilla+"

[game]
runtime = "java"                 # later: a Rust rewrite's id (see Rust rewrites)
policy = "latest-release"        # latest-release | latest-snapshot | exact | follow-pack
version = "26.1.2"               # only read when policy = "exact"
april-fools = false

[loader]
kind = "fabric"                  # absent = vanilla
policy = "latest"                # latest | exact
# version = "0.18.1"

[pack]                           # optional; at most one
source = "modrinth"              # modrinth | curseforge
project = "abc123"
policy = { pack = "3.x", channel = "release" }   # see "Version ranges"
droppable = "auto"               # auto | yes | no
disabled = ["sodium-extra"]      # the user's overlay on the pack group

[[mod]]
source = "modrinth"
project = "AANobbMI"             # Sodium
policy = "latest"                # latest | exact | a range
droppable = "auto"
enabled = true

[[mod]]
source = "local"
file = "sha512:9f2c…"            # a jar the user dropped in
```

### `instance.lock`

Written only by the launcher, always whole, through a temporary file and a
rename.

```toml
format = 1
resolved-at = 2026-11-28T14:02:11Z

[game]
version = "26.1.2"
data-version = 4671              # the world version this game writes (example value)

[loader]
version = "0.18.1"

[pack]
version-id = "Xy12…"
version-number = "3.4.0"
status = "active"                # active | suspended

[[pack.file]]                    # every file the pack installed, for 3-way updates
path = "config/sodium-options.json"
hash = "sha512:…"

[[mod]]
key = "modrinth:AANobbMI"
group = "user"                   # user | pack
version-id = "…"
file = "sha512:…"
droppable = true                 # the decision, after the guess and overrides
status = "active"                # active | suspended | shadowed | disabled
# reason = { no-version-for = "26.2" }      # when suspended
# reason = { needs = "modrinth:P7dR8mSH" }  # suspended because a dependency is
# shadowed-by = "pack"                      # when shadowed
```

The lock keeps suspended mods' last good versions, so a restore that finds
nothing newer can fall back to them if they turn out compatible again.

## Versions

### Ordering

Version strings are never compared. Mojang's manifest already orders every
version and gives its type (`release`, `snapshot`, `old_beta`, `old_alpha`)
and release time. The manifest's order is the order.

Naming changed in 2026: releases are now `YY.D[.H]` (`26.1`, `26.1.2`) and
snapshots `26.1-snapshot-N`, replacing `1.21.x` and `25w41a`. Pre-releases
and release candidates keep `-pre-N` / `-rc-N`. Because ordering comes from
the manifest, the launcher doesn't care which scheme a version uses.

### Families

A version belongs to a **family** for ranges like `mc: 1.21.x` or `mc: 26.x`:

- A release's family is its dotted prefix: `26.1.2` is in `26`, `26.1` and
  `26.1.2`; `1.21.4` is in `1`, `1.21`, `1.21.4`.
- A new-style snapshot, pre-release or RC belongs to the release in its name
  (`26.1-snapshot-3` → `26.1`), flagged as pre-release.
- An old-style snapshot (`25w41a`) belongs to the first release after it in
  the manifest.

### World versions

Each version's JSON (inside the client jar, `version.json`) gives its world
data version. Each world's `level.dat` (NBT) records the data version it was
last saved with. The **downgrade guard** refuses to launch a world whose data
version is newer than the game's, whatever the policy says, and offers the
latest backup older than that instead.

### Pack version ranges

Pack version numbers aren't standardized, so ranges are checked leniently:

1. Try to read a version as semver after stripping a leading `v` and taking
   the first `\d+(\.\d+)*` run. `3.x` then means "major 3".
2. A pack whose versions mostly don't parse falls back to publish-date order,
   and only `latest` and `exact` are offered for it.
3. The channel (`release`, `beta`, `alpha`) comes from the platform's own
   field, never from the version string.

## Resolving

### The catalog

```rust
trait Catalog {
    fn game_versions(&self) -> &[GameVersion];               // manifest order
    fn loader_versions(&self, loader: Loader, game: &GameVersion) -> Vec<LoaderVersion>;
    fn mod_versions(&self, key: &ModKey) -> Vec<ModVersion>; // with game versions, loaders, deps, sides
    fn pack_versions(&self, key: &ModKey) -> Vec<PackVersion>;
}
```

`sunset-core` builds a catalog snapshot from cached and freshly fetched data;
tests build one by hand.

### `resolve()`

Steps, in order:

1. **Game version.** From `game.policy`. `follow-pack` takes it from the pack
   version chosen in step 3, so steps 2–3 run first for those instances.
2. **Pack version.** The newest pack version matching the pack's range and
   channel that targets the game version (or, for `follow-pack`, any game
   version allowed). No match: the pack is suspended if droppable, otherwise
   the plan is **blocked** with the reason.
3. **Loader.** The newest loader version for the game version, or the pinned
   one. None: every mod is suspended for this launch and the instance runs
   vanilla; if any mod is not droppable, the plan is blocked instead.
4. **Mods.** For each user mod, the newest version that matches its policy,
   game version and loader. None: suspended with `no-version-for`. Pack mods
   take the pack version's files as given.
5. **Duplicates.** A user mod the active pack also has is `shadowed`.
6. **Dependencies.** Required dependencies are checked across both groups,
   repeatedly until nothing changes: any mod whose dependency is missing,
   suspended or disabled is suspended with `needs`. Missing dependencies that
   are available get added automatically, in the same group as the mod
   needing them.
7. **Droppable check.** Any non-droppable mod or pack that ended up suspended
   blocks the plan.

The result:

```rust
enum Plan {
    UpToDate,
    Change(Change),          // the new lock, plus what differs and why
    Blocked(Vec<Blocker>),   // why the instance can't move forward
}
```

`Change` lists the decisions a person should see: a game version bump (so a
world backup), mods suspended or restored, pack config conflicts, and
CurseForge files that need a manual download.

### Guessing droppable

`droppable = "auto"` is decided from the signals available, most specific
first:

1. The jar's own metadata: `"environment": "client"` in `fabric.mod.json`.
   NeoForge has no direct field; `displayTest = "IGNORE_ALL_VERSION"` in
   `neoforge.mods.toml` (the mod doesn't need to be on the server) is a hint,
   weaker than the platform signals below.
2. Modrinth's `client_side` / `server_side`: client required or optional and
   server `unsupported` → droppable.
3. CurseForge's environment tags on the file (`Client` without `Server`).
4. Nothing conclusive → **not droppable**. A wrong "no" only blocks an update
   and asks the user; a wrong "yes" can damage a world.

## The update state machine

One instance's update, run by `sunset-core` on a worker thread:

```
          ┌───────────┐
          │   Idle    │◄──────────────────────────────────────┐
          └─────┬─────┘                                       │
     check (launch, timer, user)                              │
          ┌─────▼─────┐   offline / API down                  │
          │ Fetching  ├───────────────────► keep lock ────────┤
          └─────┬─────┘                                       │
          ┌─────▼─────┐   UpToDate                            │
          │ Resolving ├───────────────────────────────────────┤
          └─────┬─────┘   Blocked → report reasons ───────────┤
                │ Change                                      │
          ┌─────▼─────────┐  declined                         │
          │ Confirming?   ├───────────────────────────────────┤
          └─────┬─────────┘                                   │
          ┌─────▼─────┐                                       │
          │ BackingUp │  only when the game version changes   │
          └─────┬─────┘                                       │
          ┌─────▼───────┐  hash mismatch / network error      │
          │ Downloading ├──────────────► discard, keep lock ──┤
          └─────┬───────┘                                     │
          ┌─────▼──────┐                                      │
          │ Committing │  write lock (rename), apply pack     │
          └─────┬──────┘  files, record history ──────────────┘
```

- **Confirming** only stops when the user has to decide: pack config
  conflicts, manual CurseForge downloads, or a setting that asks before game
  version bumps. By default bumps apply on their own, after the backup.
- **BackingUp** archives every world the bump would touch, as `.tar.zst`.
  Retention is a setting (by default the last 5 per world).
- **Downloading** writes into the store, verified by hash. Nothing in the
  instance changes yet.
- **Committing** is the only step that changes the instance: pack files
  (three-way, from the old lock's `pack.file` hashes), then the lock by
  rename. The previous lock is kept as `instance.lock.prev` for a one-step
  rollback of the mod set (worlds roll back through backups, not this).

At launch, the check has a short time limit (a few seconds). If it runs out,
the game launches from the current lock and the check carries on in the
background, applying next time.

## Launching

```rust
trait Runtime {
    /// Make sure everything this game version needs is on disk.
    fn prepare(&self, ctx: &mut LaunchCtx) -> Result<Prepared>;
    /// The process to spawn, with its arguments and environment.
    fn command(&self, prepared: &Prepared, session: &Session) -> Result<Command>;
}
```

The **Java runtime** (`sunset-launch`):

1. Read the version JSON; apply the loader's patch (Fabric's profile JSON, or
   NeoForge's after its installer processors have run).
2. Filter libraries by OS and architecture rules; download libraries, assets
   and the client jar; extract natives for versions that still ship them
   separately. Replace missing arm64 natives for old versions.
3. Pick the JRE from the version's `javaVersion.component` (Java 25 for 26.1)
   and install it from Mojang's runtime manifest if missing. A user-chosen
   Java overrides it.
4. Fill in argument templates (`${auth_access_token}`, `${game_directory}`…),
   and handle the old `minecraftArguments` string for old versions.
5. Spawn with the game directory as the working directory; stream stdout and
   stderr into a per-launch log, parsing log4j's XML layout when enabled.

## Jobs and events

`sunset-core` runs work as **jobs** on a small thread pool: checks, updates,
installs, launches, imports. Each job sends `Event`s (progress, state changes,
questions, finished) to whoever started it, through a callback the front end
gives:

- `sunset-gui` forwards events into `ossteam_ui::Sender`, which wakes the UI
  loop.
- `sunset-cli` prints them, and answers questions from the terminal (or from
  flags like `--yes`).

Two jobs never touch the same instance at once; a per-instance lock file
guards against a second launcher process too.

## Authentication

The device-code flow first (it works in a terminal and needs no redirect
server), then a browser redirect to a loopback port for the GUI. Tokens:
the Microsoft refresh token goes in the OS keyring; Xbox and Minecraft tokens
are re-derived as they expire. Several accounts can be signed in, with one
default and an optional per-instance choice.

The Azure app registration needs Mojang's approval before it can call the
Minecraft API, which takes time: apply before v0.1 work reaches launching.

## Rust rewrites

Planned, not in a milestone yet. Rust rewrites of the Minecraft client are a
second kind of `Runtime`, alongside Java. What stays the same and what
changes:

- **Shared:** accounts and tokens (the rewrite gets them through its own
  arguments or environment), Mojang's assets (downloaded by the launcher from
  Mojang for a signed-in owner, never redistributed), worlds and the
  downgrade guard (a rewrite declares the data version it reads and writes),
  backups, and the update state machine.
- **Per runtime:** how the game is obtained (a rewrite's release builds,
  through a small provider descriptor: where releases live, which Minecraft
  version each one is compatible with, its checksums), how it's launched, and
  what content it takes. Java mods and loaders don't apply; a rewrite's own
  plugin system would be its own content source.
- **Consequences now:** `game.runtime` is in `instance.toml` from format 1;
  `Runtime` is a trait rather than Java code inline; content sources and
  loaders are keyed by runtime; and the resolver treats "loader" and "mods" as
  optional, so a runtime without them still resolves.

## Testing

- `sunset-resolve`: table-driven tests over hand-built catalogs, one per rule
  in PLAN.md (a mod with no version for a new release, a dependency chain
  being suspended, a pack falling behind, a non-droppable mod blocking, a
  shadowed mod coming back), plus property tests that a resolved plan never
  contains a mod whose dependency isn't active.
- API clients: recorded responses, replayed offline.
- `sunset-mojang` and `sunset-launch`: argument building checked against
  recorded version JSONs from several eras (pre-1.6, 1.13 argument rules,
  1.21, 26.1).
- `sunset-instance`: crash-safety tests that kill the commit at each step and
  check the instance is either fully old or fully new.
