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
  pool; progress goes out as events. Nothing becomes async, in our code or
  through a dependency, unless that's been decided for it specifically.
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
| `sunset-auth` | Microsoft → Xbox Live → XSTS → Minecraft auth, device-code flow, refresh, token storage; Prism Launcher's accounts | types, net |
| `sunset-modrinth` | Modrinth API v2 client | types, net |
| `sunset-curseforge` | CurseForge API client, build-time key, Murmur2 fingerprints | types, net |
| `sunset-loader` | Loader installs as version-JSON patches: Fabric (v0.1), NeoForge (1.0) | types, net, mojang |
| `sunset-store` | The hash-addressed file store, reading mod metadata out of jars (`fabric.mod.json`, `neoforge.mods.toml`) | types |
| `sunset-pack` | Reading `.mrpack` and CurseForge pack zips into one pack model | types, store |
| `sunset-resolve` | `resolve()`: catalog snapshot + spec + lock → plan. Pure. | types |
| `sunset-instance` | `instance.toml` and `instance.lock`, worlds, backups, the downgrade guard, assembling `mods/` | types, store |
| `sunset-launch` | The `Runtime` trait; the Java runtime: JRE install, classpath, arguments, spawning, logs | types, net, mojang, loader |
| `sunset-core` | Ties it together: jobs, the update state machine, events | all of the above |
| `sunset-cli` | `sunset` binary: commands over `sunset-core` | core, and the crates whose types it shows |
| `sunset-gui` | `sunset-gui` binary on `ossteam-ui` (v0.2) | core, `ossteam-ui` |

`sunset-resolve` depends only on `sunset-types` on purpose: it sees the world
through a `Catalog` trait (below) and never touches the network, files or the
clock.

## Storage

Directories come from the platform convention: on Linux `sunset-launcher` in
`$XDG_DATA_HOME` (`~/.local/share`) for data and in `$XDG_CONFIG_HOME`
(`~/.config`) for settings; on Windows `SunsetLauncher` in the Roaming AppData
known folder (`%APPDATA%`), and on macOS
`~/Library/Application Support/SunsetLauncher`, for both. They're found with
the `dirs` crate. `SUNSET_DATA_DIR` and
`SUNSET_CONFIG_DIR` override them. Everything sits under one data root so reflinks
work between the store and instances.

```
<data>/
  store/sha512/ab/cdef…          every mod, pack file and resource pack, stored once
  store/checked/ab/cdef…         each one's size and time when last found good
  store/incoming/                files on their way into the store
  meta/                          what launching needs from Mojang and Fabric, kept for offline
  meta/jars/ab/cdef…             cached jar metadata
  meta/packs/ab/cdef…            what each pack file was read into, or why it can't be
  meta/server-packs/ab/cdef…     the same, read for a server
  meta/sha1/ab/cdef…             the SHA-512 of a file in the store that was downloaded
                                 by its SHA-1 (CurseForge's), so it isn't downloaded again
  mojang/                        shared by every instance, in Mojang's layout
  mojang/versions/<id>/          version JSON, client jar, server jar, extracted natives
  mojang/versions/<id>/server/   what a server jar since 1.18 has inside it, unpacked
  mojang/libraries/
  mojang/assets/                 objects, indexes and log configurations
  runtimes/java/<component>/<sha1>/  Mojang-provided JREs, each build apart
  runtimes/java/<component>/<sha1>.json  what each one consists of
  instances/<id>/
    instance.toml                spec (user-edited)
    instance.lock                state (launcher-written)
    instance.lock.prev           the one before, for a rollback
    instance.journal             a commit being carried out (see Committing)
    instance.restore             a world being replaced (see Restoring)
    instance.placed              what was placed in game/ (see Assembling mods/)
    instance.busy                locked by the launcher that is working on it
    natives/                     where the game extracts natives, if it does that
    logs/                        what the game printed, a file for each launch
    game/                        the game directory: saves, config, resourcepacks…
      mods/                      assembled at launch, never the source of truth
  backups/<instance>/<world>/<timestamp>.tar.zst
  accounts.toml                  the accounts added, and the default one; no tokens
<anywhere>/<folder>/             a portable server: the server's own folder, where it runs
  sunset/                        instance.toml, the lock and the rest, as in instances/<id>/
    logs/
    backups/<world>/<timestamp>.tar.zst
  server.properties, mods/, world/…  what is in game/ for any other instance
<config>/settings.toml           launcher settings: [java], [updates] and [backups] as in
                                 instance.toml, which overrides each setting; the
                                 CurseForge key, as api-key under [curseforge], over
                                 the one built in. Read once, at start, never written
```

A **portable** server lives in a folder of its choosing instead of
`instances/<id>/`, which is also its game directory, so it has no `game/`; the
launcher's files for it, its logs and its world backups go in `sunset/` at the
top, so they go with the folder when it's moved or copied. It's found by its
folder (absolute and without links, so that a folder is one instance however
it's reached), and shown by the folder's name. Jars, libraries, the store and
`meta/` stay in the data folder, as for every instance. It's made in an empty
folder, a new one, or one a server ran in already, whose world and mods are
then kept: everything else is written first and `sunset/` last, renamed into
place, so the folder is an instance only once that is there. A folder with a
`sunset/` already is refused, whether it's an instance or the user's. Only
servers can be portable for now.

`sunset/` is the launcher's on every server, as any server may be portable or
exported into a folder that is: a pack read for a server can't have files there,
and a `level-name` of `sunset` is an error.

The launcher's own tokens go in the OS keyring (Secret Service, Windows Credential
Manager, macOS Keychain); Prism's stay in Prism's file. When there's no keyring, the launcher warns and stores the refresh
token in a file only the user can read (mode 0600).

### Checking the store

Files get from the store to an instance as a reflink, or as a copy where those
don't work (ext4, NTFS, a different file system). They are never hard-linked: that
would be the same file, so something that writes to it in place (rather than
replacing it, as most updaters do) would change the store and every other
instance that has it. The price is that without reflinks, each instance takes up
the space of its own mods.

Before a file is placed, `sunset-store` compares its size and modification time
(its **stamp**) with those recorded when it was last found good, and hashes it
again if they differ. A stamp less than about 2 seconds old is never recorded, as
a later write could still get the same time, so a new file is hashed until it's
that old. A program that writes to a file and restores its time isn't noticed. A
damaged file is downloaded again, or reported if it's a local jar, which nothing
else has a copy of. It is left in the store until a good one replaces it. A
full check (`Store::verify`) reads the file whatever its stamp says, and one it
finds damaged loses its recorded stamp, so it's read until it's replaced.

### Assembling `mods/`

Jars in `mods/` that the launcher didn't place, or that changed since (a mod
that updates itself), are the user's. Before resolving, `sunset-instance`
**imports** them: each is copied into the store and added to the user group as
`source = "local"`, so suspending or shadowing it works like for any other mod.
Its jar metadata alone decides compatibility. The jar itself stays where it is
for now. One that can't be read, or has no metadata for a loader we know, isn't
imported, only reported.

Every update then looks the spec's local files up (jars, and resource and shader
packs added by path): on Modrinth by SHA-512, then on CurseForge by its Murmur2
fingerprint for what Modrinth doesn't know. Each platform is a module of
`sources/` behind one `Platform` trait, which says how it knows a file; the
order they're asked in is `Online`'s alone. Those found, of a project the spec
doesn't follow already, are offered in one question: each chosen follows its
project from then on, keeping its settings, and the rest get `track = false` and
aren't asked about again. "Later" (what the CLI answers without a terminal)
changes nothing, so they're asked about at the next update. `sunset add` with a
file's path asks the same before adding it, even about one kept before; offline,
it adds the file as it is. CurseForge's fingerprint lookup is only trusted for
file ids: what it says of a file can be out of date, so the files are read again
by id.

If the instance already has that mod, the tracked one wins and the new jar is
shadowed, so a mod that updates itself doesn't stop following its platform. The
user is told, and can switch to the jar.

A jar that changed where the launcher placed one from a platform, and that is
still the same mod at the same version, is damaged rather than the user's, as a
mod that updates itself changes its version: it isn't imported, only reported,
and assembling sets it aside and places the store's copy again. If the store
hasn't got the jar that was placed, the same mod is taken to be damaged.

A local jar has no platform to follow, so if its contents change, they are what is
used from then on: the spec's entry gets the new hash and keeps its settings. That
goes for a jar where a local one was placed, or (before it's placed) with the name
the spec has for one, if it has the same mod id. The old one stays in the store
for a rollback.

Before each launch, after resolving, `game/mods/` is **assembled** to match the
lock:

1. What the store lacks of what the lock wants is copied into it from where
   `instance.placed` says it was placed, if it's there as it was: a folder
   copied from another computer, such as an exported server, brings its own.
   Then every active mod is checked (above). If one is missing or damaged,
   nothing is changed.
2. What to do is worked out. An imported jar is removed once the lock has its
   hash, or if an active mod has the same mod id; until then (a held instance,
   say) it stays, and the game loads it. If that active mod is the local one it
   was changed from, it stays too, and the old one isn't placed. Something at a
   path the launcher placed a jar at that isn't a readable mod any more, or is a
   damaged one (above), is renamed to `<name>.changed`. Subfolders, links, `.jar.disabled` files and everything
   else are left alone.
3. `instance.placed` is written, with both what it listed before and what will be
   placed.
4. Files the launcher placed that aren't wanted any more are removed, and the
   missing ones are reflinked or copied from the store under the file name in
   the lock. What is to be removed is hashed first, whatever its stamp.
   A name that is taken, ignoring case, by a file that stays or an earlier mod
   gets the start of the file's hash added.
5. `instance.placed` is written again, with only what was placed.

`instance.placed` lists the path and hash of every file the launcher placed, and
its stamp once it's old enough, so that unchanged files aren't read every launch.
A file is synced when its stamp is first listed, not when it's placed: syncing
150 fresh files takes a hard disk several seconds, and later on no time. Until
then it's hashed, so one that a power cut left half-written is noticed.
Since it has the old and new ones while files change, a crash can't make one of
ours look like the user's. A listed file that has another hash is never removed
unless it has been imported.

`resourcepacks/` and `shaderpacks/` get their managed files the same way.
Unmanaged files there are left alone.

## Data model

### `instance.toml`

```toml
format = 1
name = "Vanilla+"
# account = "069a79f444e94726a5befca90e38aaf5"  # who plays; absent = the default account

[game]
runtime = "java"                 # later: a Rust rewrite's id (see Rust rewrites)
# side = "server"                # client (absent) | server: a dedicated server, which
                                 # has no account, resource packs or shader packs, and
                                 # is made only once Minecraft's EULA is accepted
policy = "latest-release"        # latest-release | latest-snapshot | exact | follow-pack
version = "26.1.2"               # only read when policy = "exact"
april-fools = false
# standalone = true              # a server only: its jars and start scripts are kept
                                 # in its folder, so it runs with Java alone

[loader]
kind = "fabric"                  # absent = vanilla
policy = "latest"                # latest | exact
# version = "0.18.1"

[pack]                           # optional; at most one
source = "modrinth"              # modrinth | curseforge
project = "abc123"
policy = { pack = "3.x", channel = "release" }   # see "Version ranges"
droppable = "auto"               # auto | yes | no
disabled = ["sodium-extra"]      # the user's overlay: mod ids, keys or file paths
enabled = ["shaderpacks/x.zip"]  # optional files turned back on, not asked about again
# version = "Xy12…"              # with policy "exact"; absent = what's installed

[[mod]]
source = "modrinth"
project = "AANobbMI"             # Sodium
policy = "latest"                # latest | exact | a range
droppable = "auto"
enabled = true
# version = "…"                  # with policy = "exact"; absent = what's installed

[[mod]]
source = "local"
file = "sha512:9f2c…"            # a jar the user dropped in
file-name = "my-mod.jar"         # what it was called
# track = false                  # keep it as it is, though a platform has it

[[resource-pack]]                # also [[shader-pack]]; always droppable
source = "modrinth"
project = "…"
policy = "latest"

[java]                           # optional, overrides settings.toml
path = "/usr/bin/java"           # absent = the one Mojang provides
memory = "4 GiB"                 # how much the game may use
arguments = ["-XX:+UseZGC"]      # for the JVM, instead of those Mojang suggests

[updates]                        # optional, overrides settings.toml
at-launch = "ask"                # ask | before | after

[backups]                        # optional, overrides settings.toml
keep = 5                         # per world
# size-budget = "20 GiB"         # absent = no limit
```

### `instance.lock`

Written only by the launcher, always whole, through a temporary file and a
rename. File names are in it so that launching needs no platform.

```toml
format = 1
resolved-at = 2026-11-28T14:02:11Z

[game]
version = "26.1.2"
data-version = 4671              # the world version this game writes (example value)
# held = true                    # set by a rollback, cleared by `sunset resume`

[loader]
kind = "fabric"
version = "0.18.1"

[pack]
key = "modrinth:abc123"
version-id = "Xy12…"
version-number = "3.4.0"
status = "active"                # active | suspended

[[pack.file]]                    # every file the pack installed, for 3-way updates
path = "config/sodium-options.json"
hash = "sha512:…"

[[mod]]
key = "modrinth:AANobbMI"
mod-id = "sodium"                # from the jar; what duplicates and dependencies match on
group = "user"                   # user | pack
version-id = "…"
file = "sha512:…"
file-name = "sodium-fabric-0.8.14+mc26.1.2.jar"
droppable = true                 # the decision, after the guess and overrides
status = "active"                # active | suspended | shadowed | disabled | other-side
# reason = { no-version-for = "26.2" }      # when suspended
# reason = { needs = "modrinth:P7dR8mSH" }  # suspended because a dependency is
# reason = { needs-mod = "sodium" }         # the same, for a mod id its jar needs
# reason = { no-loader-for = "26.2" }       # the loader has no version for it
# reason = "no-loader"                      # the instance runs vanilla
# reason = { incompatible-with = "modrinth:AANobbMI" }
# reason = "pack-suspended"
# shadowed-by = "pack"                      # or another mod's key, when shadowed
```

`instance.toml` belongs to the user: when the launcher changes it, only what
changed is rewritten, and comments and layout stay.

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

The manifest doesn't say which snapshots are April Fools' jokes. Those from
31 March to 2 April count as one if their name isn't that of an ordinary snapshot
of their time (`24w14potato`; `26w14a`, as weekly names ended in 2025).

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
last saved with; if that can't be read, its `level.dat_old` does. Worlds from
before there were data versions count as 0. The player picks the world inside the
game, so the **downgrade guard** works per instance: before launching, it warns
about every folder in `saves/` that is newer than the game or whose version can't
be read, offers the latest backup the game can open, and then launches.

A **server** opens one world: the folder in `game/` that `level-name` in
`server.properties` names, `world` if it names none. That one is backed up,
restored and guarded, and others in `game/` aren't worlds to the launcher. The
file is read as Java reads properties (UTF-8, or Latin-1 if it isn't), and
nothing else in it is read. A `level-name` that isn't a folder's name, such as
`worlds/a` or `../a`, is an error wherever worlds are needed, as a world outside
`game/` can't be backed up.

### Pack version ranges

Pack version numbers aren't standardized, so ranges are checked leniently:

1. Try to read a version as semver after stripping a leading `v` and taking
   the first `\d+(\.\d+)*` run, skipping one that is a Minecraft version the
   file targets if there's another (`mc1.21.1-0.6.0-fabric` is 0.6.0). `3.x`
   then means "major 3". Mods use their jar's own version once it's been read.
2. A pack whose versions mostly don't parse falls back to publish-date order,
   and only `latest` and `exact` are offered for it.
3. The channel (`release`, `beta`, `alpha`) comes from the platform's own
   field, never from the version string.

In a pack's policy, `mc` defaults to `exact` when `pack` is given and to
`latest` otherwise. It only applies to `follow-pack` instances.

## Resolving

### The catalog

```rust
trait Catalog {
    fn game_versions(&self) -> &[GameVersion];               // manifest order
    fn loader_versions(&self, loader: Loader, game: &GameVersionId) -> &[LoaderVersion];
    fn mod_versions(&self, key: &ModKey) -> &[ModVersion]; // with game versions, loaders, deps, sides
    fn pack_versions(&self, key: &ModKey) -> &[PackVersion];
}
```

`sunset-core` builds a catalog snapshot from cached and freshly fetched data,
including the versions the lock names even if their platform has since removed
them; tests build one by hand. It fetches everything the spec and the lock name,
and what the versions that could still be chosen (those for the current game
version or a newer one) require, until nothing new turns up. That goes in rounds,
8 projects at a time: Modrinth has no request for many projects' versions, and
allows 300 requests a minute. Asking for every version by id would take more
requests for mods with long histories, and couldn't leave out other loaders'
versions. CurseForge lists a project's files 50 at a time, newest first, so a
mod's list stops at the release before the oldest game version the instance may
move to: work on that version hadn't started then. Resource and shader packs'
lists don't stop, as an old file of theirs is often given newer game versions.
The versions the lock or the spec names are looked up by id if the list didn't
reach them. A file CurseForge gives only a SHA-1 for is found in the store by it
(`meta/sha1/`) if it was downloaded before; otherwise it is downloaded when
resolving asks for it, checked by SHA-1 and size, and stored by the SHA-512
worked out then. Jars read before
are known by their hash, and the user's own are their own only version. So are
the jars of a pack that no platform knows: they are mods of the pack like any
other, keyed `local:sha512:…`. It gets
them through a `Sources` trait, so the update is tested without a network.

A pack's versions are listed, but none is read until resolving asks for it.
Then its file is downloaded and read (see [Reading packs](#reading-packs)), and
its jars are looked up as the user's own files are, Modrinth then CurseForge,
one request each: those found are their projects' versions, whatever the pack
calls the file, and never wait for a person to download them, as the pack
brings them. What a CurseForge pack names
is looked up on CurseForge by file id, in one request too. The pack's mods aren't asked
about one by one, as a pack can have hundreds; only what they require and the
pack doesn't have is fetched, as for the user's mods. What a pack's file was read
into is kept by its hash, like a jar's metadata, so it's read once and needn't
stay in the store; it's read again if a file it had inside it is gone. The
installed pack version is looked up by its id if its platform no longer lists
it, as mods' versions are.

### `resolve()`

A held instance (see [Rollback](#rollback)) is `UpToDate` without resolving.

For a tracking policy, the steps below run for each candidate game version,
newest first, stopping at the first that isn't blocked and never going below
the current one. The plan reports what blocked the newer ones. It is `Blocked`
only when the current version is blocked too.

Steps, in order:

1. **Game version.** From `game.policy`. `follow-pack` takes it from the pack
   version chosen in step 2, so step 2 runs first for those instances.
2. **Pack version.** The newest pack version matching the pack's range and
   channel that targets the game version (or, for `follow-pack`, any game
   version allowed). An installed pack never goes back to an older pack version
   for the same game version. Once a pack version's file has been read, what it
   names goes over the platform's listing: the one game version it was made for,
   and its loader. A version that needs a newer loader than the instance can run
   (see step 3) is passed over. No match: the pack is suspended if droppable,
   otherwise the plan is **blocked** with the reason, which is the loader if
   that is all that stopped it.
3. **Loader.** The newest loader version for the game version, or the pinned
   one, but never older than the one the pack names. None: every mod is
   suspended with `no-loader-for` and the instance runs
   vanilla; if any mod is not droppable, the plan is blocked instead. An
   instance whose `instance.toml` has no `[loader]` (`sunset loader <id> none`)
   runs vanilla as the user chose: its mods are suspended with `no-loader`, and
   nothing is blocked.
4. **Mods.** For each user mod, the newest version that matches its policy,
   game version and loader, from the most stable channel that has one. None:
   suspended with `no-version-for`. Pack mods
   take the pack version's files as given. Resource and shader packs resolve the
   same way, without a loader or dependencies, and are always droppable.
   **Sides.** A version that doesn't run on the instance's side is `other-side`
   and isn't installed: a client leaves out what is for servers only, and a
   server what is for clients only. Its jar's `environment` or its platform's
   support for the side says so; either is enough. Nothing is added for its
   dependencies, and a mod that needs it is suspended with `needs`. A jar bundled
   in another counts only on the side it's for, so on a server a client-only jar
   in Fabric API provides nothing.
5. **Duplicates.** A user mod the active pack also has is `shadowed`, even if
   the user disabled the pack's copy. So is the second of two user mods that
   turn out to have the same mod id.
6. **Dependencies.** Required dependencies are checked across both groups,
   repeatedly until nothing changes: any mod whose dependency is missing,
   suspended or disabled is suspended with `needs`. Missing dependencies that
   are available get added automatically, in the same group as the mod
   needing them. What a mod depends on is what its jar says; the platform's
   list only says where to get it. Then version conflicts are settled (see
   [Version conflicts](#version-conflicts)).
7. **Droppable check.** Any non-droppable mod or pack that ended up suspended
   blocks the plan.

The result:

```rust
enum Plan {
    UpToDate { passed_over: Vec<Blocker> },  // newer versions that are blocked
    Change(Box<Change>),     // the new lock, what differs and why, and passed_over
    NeedsFiles(Vec<NeededFile>), // read these, then resolve again (see Two passes)
    Blocked(Vec<Blocker>),   // why the instance can't move forward
}
```

### Two passes

Platform metadata has no mod ids and can be looser than the jar's own
requirements, and Fabric Loader refuses to start when those aren't met. So
resolving runs in passes. While it meets a jar that hasn't been read,
`resolve()` returns `NeedsFiles`; those are downloaded to the store and read,
and it runs again on a catalog that includes their mod ids, dependencies and
version ranges. The mods the user selected (and the pack) are asked for first,
so that their jars decide as soon as possible what else is needed; then what
those depend on; then, if versions conflict, others to try. Nothing is
committed before a pass asks for nothing, and jar metadata is cached by hash.
No files are asked for a game version that is blocked whatever they contain.

### Version conflicts

Fabric Loader refuses to start when a jar's `depends` range isn't met or when
something in its `breaks` is present. `conflicts` only logs a warning and is
ignored. A range on `minecraft` or `fabricloader` just rules that version of
the mod out. Between two mods:

1. **Other versions are tried first**, taking the fewest steps from the
   preferred ones, as long as that suspends nothing. So Sodium stays at the
   newest version that accepts the installed Iris. Less stable channels come
   after every release. `exact` pins and the pack's versions don't move, only
   the other side does. A file the user would have to fetch by hand isn't asked
   for just to try it, and neither is an older version that can't help (an
   older Iris, when Sodium breaks `iris <=1.12.0`).
2. **If no versions fit a `depends` range**, the mod that has it is suspended
   with `needs-mod`.
3. **If no versions fit a `breaks`**, the droppable side that takes fewer mods
   down with it is suspended with `incompatible-with`; if equal, the one named
   in `breaks`.
4. **If neither side is droppable**, the game version is blocked and both are
   named. A side counts as droppable only if all it takes down is.

A search looks at no more than 200 combinations of versions. Past that, the
conflicts are settled one at a time, so that independent ones don't multiply.

`Change` lists the decisions a person should see: a game version bump (so a
world backup), the loader's version, each mod, resource pack and shader pack
added, removed, updated (from one version number to another), suspended or
restored. What differs is a `Diff` between two locks, which a rollback shows
too. A file only the user can download (a CurseForge author's wish) is asked
for while resolving, like a jar to read: a mod's because it has to be read, a
resource or shader pack's because the lock holds its SHA-512, which CurseForge
doesn't give. So by the time there is a `Change`, every file in it is known.

Such a file is picked up from the downloads folder, as `dirs` finds it: on
Linux the one `user-dirs.dirs` names, or the home folder if it names none or
turns it off by naming the home folder, as xdg-user-dirs and browsers read it;
Windows' known folder; `Downloads` in the home folder on macOS. A front end can
name another (`Dirs::downloads`). The folder
is watched (inotify, ReadDirectoryChangesW or FSEvents, through `notify`) before
it is looked in, so nothing comes in between unseen. A file whose size is one
wanted is copied into the store's `incoming/`, and the copy is checked by the
platform's checksum, so a file still being written, or changed meanwhile, is
never taken; it stays in the downloads folder. Those there already are taken
without asking. For the rest, the job asks `Question::Downloads` with their pages
and the folder, says `PickedUp` for each as it comes, and goes on once it has
them all. An answer, or every copy of the question dropped, stops the wait, and
the update fails with the files still missing; nothing has changed. A folder
that can't be watched fails the update the same way, saying why. Files that can
be downloaded are downloaded before the wait starts.

### Guessing droppable

`droppable = "auto"` is decided from the signals available, most specific
first. "Optional on both sides" counts as nothing conclusive.

1. The jar's own metadata: `"environment": "client"` in `fabric.mod.json`.
   NeoForge has no direct field; `displayTest = "IGNORE_ALL_VERSION"` in
   `neoforge.mods.toml` (the mod doesn't need to be on the server) is a hint,
   weaker than the platform signals below.
2. The version's `environment` on Modrinth (its `client_side` and `server_side`
   are deprecated): `client_only` → droppable. Others aren't, including
   `singleplayer_only`, which runs on singleplayer's own server.
3. CurseForge's environment tags on the file (`Client` without `Server`).
4. Nothing conclusive, and the mod is there only as a dependency → droppable
   when every mod that depends on it is.
5. Nothing conclusive → **not droppable**. A wrong "no" only blocks an update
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
          ┌─────▼───────┐  hash mismatch / network error      │
          │ Downloading ├──────────────► discard, keep lock ──┤
          └─────┬───────┘                                     │
          ┌─────▼─────┐  only when the game version changes   │
          │ BackingUp ├─────► a world can't be, not skipped ──┤
          └─────┬─────┘                                       │
          ┌─────▼──────┐                                      │
          │ Committing │  write lock (rename), apply pack     │
          └─────┬──────┘  files, record history ──────────────┘
```

- **Confirming** only stops when the user has to decide: manual CurseForge
  downloads, or a setting that asks before game version bumps. By default bumps
  apply on their own, after the backup. Pack config conflicts don't stop it: the
  user's file is kept and the pack's is saved as `<name>.pack-new`. A launch-time
  update also follows `at-launch` (below).
- **Downloading** writes into the store, verified by hash. Nothing in the
  instance changes yet.
- **BackingUp** archives every world (see [Backups](#backups)), only for version
  bumps. It comes after downloading, since each download that fails would
  otherwise leave another backup and push out an older one. The user can always
  skip it, for some worlds or all.
- **Committing** is the only step that changes the instance (see
  [Committing](#committing)).

A launch checks for updates first, unless the user says to skip it, and a
check that fails (offline, say) doesn't stop it: the game starts as the instance
is. An instance that has never been installed is installed first, without
asking. When a launch-time check finds a change, the `at-launch` setting decides:
`before` applies it and then launches; `after` launches now, downloads while
the game runs, and backs up and commits once it exits; `ask` (the default)
prompts. Flags override it, and without a terminal `ask` means `before`. Nothing
is backed up or committed while the game is running.

### Committing

A commit changes several files: the pack's files in `game/`, the lock, and
`instance.lock.prev`. So it is first written down whole in `instance.journal`,
which is renamed into place once every file it needs is in the store. That
rename is the moment it happens:

1. Before it, the instance is fully old.
2. After it, the instance is fully new: whatever reads the lock takes the
   journal's if there is one, and whoever opens the instance to change it
   carries the journal out first. Each step can be done twice, so a crash in
   the middle of that is fine too.
3. Once everything is done, the journal is removed.

A file that goes missing or bad in the store after that rename has to be
downloaded again before the instance can be changed, which needs no claim.

### Pack files

Pack files are three-way, from the old lock's `pack.file` hashes. The journal
says for each file which hash it expects to find, so one the user edits between
a crash and carrying the journal out still counts as edited. Only files the pack
changed, added or dropped are looked at:

| What is there | The pack has a new one | The pack dropped it |
|---|---|---|
| What the old lock says | Replaced | Removed, with folders left empty |
| What the new lock says | Done already | — |
| Nothing (the user deleted it, say) | Placed | Nothing to do |
| Something else | Kept, the pack's goes in `<name>.pack-new` | Kept |

Everything kept is reported, again if a crash is recovered from. Dropped files go
first, as a new path may differ only in case, or be where a folder was. A file is
synced before it gets its name, as half of one would look like an edit, and the
folders before the journal is removed.

- **Paths** can't leave `game/`, are ones every platform can write, and are never
  in `mods/`: the jars a pack has there are mods of its group. A pack with two
  files in each other's place is refused. `resourcepacks/` and `shaderpacks/` are
  like any other folder, and assembling leaves the pack's files there alone.
- **Links** are followed only to somewhere else in `game/`. Nothing is written or
  removed where one leads out of it, and the file is reported. A link where a file
  should be counts as edited.
- **Suspending** a pack leaves its files, so that restoring it finds no conflicts.
  Removing it removes those that weren't edited.
- **Worlds** (anything in `saves/`; on a server, a folder at the top with a
  `level.dat` in it, as a server's world can be called anything) are placed only
  if there is none with that name, and the pack has added or changed it since the
  old lock, so one the user deleted doesn't keep coming back. They are made
  elsewhere in the folder they go in and renamed into place whole. After that they are the user's: never updated, removed or
  rolled back, as the game writes to them all the time and mixing two versions
  would break one.

### Reading packs

`sunset-pack` reads a pack version's file for a side into one model, whichever
platform it comes from: its game version, its loader and the loader version it names, the
jars it puts in `mods/`, and its other files, each with a hash, a size, where it
comes from and whether it's optional. Files the pack has inside it go into the
store as they're read. A `.mrpack` is read like this:

- **Sides.** A client gets the index's files, then `overrides/`, then
  `client-overrides/`; a server the same with `server-overrides/`. A later file
  replaces an earlier one at the same path, also one that differs only in case.
  Files the index marks unsupported on the side are left out, and optional ones
  are optional there. What is read for each side is kept apart in `meta/`.
- **`eula.txt`** at the top is left out of a server and reported, as only
  whoever runs the server accepts Mojang's EULA (see Jobs and events).
- **`mods/`.** A `.jar` directly in it is one of the pack's mods. Anything else
  there (a readme, a folder) is left out and reported: the loader wouldn't read
  it, and `mods/` is assembled by the launcher.
- **Refused:** a path a pack can't have (see [Pack files](#pack-files)), on a
  server anything in `sunset/` (see Storage), two files
  in each other's place, a link, a file to download with no SHA-512 or with a link
  that isn't HTTPS, a loader the launcher can't install, more than one loader, and
  more than 8 GiB unpacked in all.
- **The loader version** a pack names is the oldest the instance runs; the
  instance's own loader policy picks from there up. Versions are compared by
  their places in the loader's list, or by number when one isn't listed. When
  one has no number either, the loader picked is taken to be new enough, and
  the update warns that it may not be.
- **Optional files** are asked about when there's a terminal, all at once in a
  list; those turned off go into `[pack] disabled`, a mod by its key and another
  file by its path, and a later version only asks about new ones: those neither
  turned off nor in the lock. `sunset pack <id> optional` asks about all of them
  again; those turned back on go into `[pack] enabled`, so that the update that
  installs them doesn't ask either. Without a terminal they're installed, unless a flag
  says not to. The question comes once resolving has settled on a pack version,
  so only that version's files are asked about; what is turned off then resolves
  again. Unanswered, nothing changes.
- **Left out** of `mods/` is reported when a pack version is installed.
- **Unreadable** versions are passed over: the update says which and why, and
  goes on as if the platform didn't list them, so the instance keeps the version
  it has, or gets the newest other one that fits. Why is kept, so the file isn't
  downloaded again; a failure of the disk or the store isn't, and stops the
  update.

A CurseForge pack is a zip with `manifest.json` and the folder it names
(`overrides` unless it says otherwise). Which kind a stored pack is, is told by
the index it has. It's read the same way, with these differences:

- **Sides.** There is one overrides folder, which both sides get. What the
  manifest names has no sides of its own: a mod goes by the `Client` and
  `Server` tags of its file on CurseForge, as the user's mods do, so a server
  leaves out what is for clients only. A server gets no resource or shader packs.
- **What it names** (`projectID`, `fileID`) is kept as it is, and looked up on
  CurseForge each time the pack version is read: what kind of project each file
  is of says where it goes. A mod is one of the pack's mods, a resource pack goes
  in `resourcepacks/` and a shader pack in `shaderpacks/`, under the file's
  name. Anything else (a world, a data pack) is left out and reported. A file
  CurseForge no longer has makes the version unreadable, but that isn't kept, as
  it depends on CurseForge, not the file.
- **`required: false`** makes a file optional, asked about as any other.
- **What it has inside it goes over what it names**: a jar in its `mods/` with
  the name of one it names, or a file at the same path, is the one installed.
  Of two it names under one file name, the first is.
- **Hashes.** CurseForge gives SHA-1s only. Mods are downloaded when resolving
  asks for their jars. Resource and shader packs are installed by hash, so those
  the store doesn't have yet are downloaded once the optional files have been
  chosen, and only those turned on. A pack's own zip is found in the store by
  its SHA-1 as well, so a version read before isn't downloaded again.
- **Refused:** a loader other than Fabric or NeoForge (Forge, Quilt), more than
  one, no game version, a `manifestType` other than `minecraftModpack`, and a
  `manifestVersion` other than 1. Versions CurseForge tags only with loaders the
  launcher can't install aren't listed at all, as on Modrinth.
- **Server packs.** CurseForge's separate server-pack files aren't used: a server
  is installed from the same manifest and overrides, as above.

### Backups

A backup is a `.tar.zst` of a world's folder, named by the time in UTC with `-`
for `:`. zstd runs at level 1, as region files are compressed already.
`level.dat` and `level.dat_old` come first, so finding out which games can open a
backup takes only its start, and nothing has to be kept beside it.

- **Links** are followed, as the game changes what they lead to as well. One that
  leads nowhere or to a folder it's in, or something that is neither a file nor a
  folder, means the world can't be backed up.
- **Open worlds** can't be backed up. Games since 1.16 lock `session.lock`, with
  `fcntl` on Unix, which isn't what std locks with. The launcher takes that lock
  while it works on a world, so that no game opens it meanwhile. On Unix closing
  any handle of a file lets go of its lock, so `session.lock` is never read or
  backed up. Older games don't lock it, and there is no telling with them.
- **All or none.** A world that can't be backed up stops the bump, which then
  leaves no backups. All worlds that are open are reported at once.
- **Skipping** is up to the user each time, for every backup: before a bump, when
  one fails, and before restoring. Without a terminal it takes a flag. Nothing
  skips by default.
- **Pruning** follows the commit. `keep` is how many are kept per world (5 by
  default), and an optional `size-budget`, over the whole instance, deletes the
  oldest first. A world's latest always stays.

### Restoring

The backup is unpacked beside the world, and then what is there now is backed up,
unless the user skips that. Until both are done nothing changes, and nothing is
pruned, so a restore can be undone. An open world is never replaced, whatever is
skipped. If the world is a link, what it leads to is replaced.

The two then change places, which takes two renames. `instance.restore` has their
names meanwhile, and is dealt with before anything else is done to the instance:

| What there is | What happens |
|---|---|
| The old world hasn't been moved | The new one is removed |
| Neither has the name | The new one gets it, or the old one if the new is gone |
| The new one has it | The old one is removed |
| Another world was given it in between | The new one becomes `<name> (restored)` |

A world that was moved aside isn't called `.part`, as what is gets cleaned up.

### Rollback

`instance.lock.prev` allows a one-step rollback of the mod set (worlds roll back
through backups, not this). It is a commit like any other, so the pack's files
go back three-way too: those the user hasn't edited since get their old
contents, which are in the store as long as a lock or `instance.lock.prev`
names them. Rolling back again goes forward again, still held.

Worlds aren't rolled back, but when the game version changes they are backed up
first, as for an update, with the same questions.

Rolling back sets `held` in the lock and leaves `instance.toml` alone. A held
instance gets no updates until `sunset resume`, and status shows the hold.

### Check time limit

At launch, the check has a short time limit (a few seconds). If it runs out,
the game launches from the current lock and the check carries on in the
background, applying next time.

## Network

`sunset-net` is the only crate that opens connections. TLS is rustls with ring
and the platform's certificate verifier, as in OSSteam, and only HTTPS is
allowed, also after a redirect.

- **Retries.** Timeouts, dropped connections, 408, 429 and 5xx that can pass are
  tried 4 times, waiting longer each time or as long as the server asks, up to
  a minute. A host that can't be found counts as being offline and isn't
  retried, so an offline launch isn't held up.
- **Timeouts.** A download may take as long as it likes, but not go 30 seconds
  without receiving anything.
- **Downloads.** 8 at a time, each written beside its destination, checked
  (size, SHA-512 or SHA-1), synced to disk and then renamed into place. A file
  can have several URLs. The first failure stops the batch; files that had
  finished stay.

Modrinth's data is read cautiously: a channel it adds later counts as alpha, an
environment as unknown, and a pack for an unknown loader is not a vanilla pack.
It renames 12 of Mojang's versions (`1.14-pre1` for `1.14 Pre-Release 1`), which
`sunset-modrinth` translates both ways. File names that could leave their folder
are refused.

Of Mojang's data, only the version manifest and the list of Java runtimes change;
both are kept in `meta/` for when there is no network. A launch asks for them each
time, and uses the copy only when Mojang can't be reached (offline, or an error
that may pass). Updates never use the copy: they aren't made from what was known
before. Everything they lead to has a SHA-1
and is downloaded like any other file. `sunset-mojang` only says what to download
and where it goes. A kind of version it doesn't know is left out, a rule with
anything it doesn't know doesn't apply, and a path or link that could leave its
folder is refused. Java's files are downloaded as they are, about 110 MB; the LZMA
versions would make it 80, but need another dependency.

Fabric's meta API names game versions as Mojang does. Asked about one, it lists the
same loaders as for any other, in 600 KB, so `sunset-loader` reads two short lists
instead: the loaders, and the game versions they support. A game version that isn't
listed has no loader. What a loader changes (its **profile**) stays the same for the
same loader and game version, so it is kept too, and only asked for once. Fabric Loader itself, intermediary
(which 26.1 and newer don't have) and, up to Loader 0.14.25, other libraries have no
checksum in it. Theirs is read from the file beside each on Fabric's Maven:
`.sha512`, or `.sha1` if there is none, as for old ones. It comes from the same
server as the jar, so it guards against damage, not against a server that has been
broken into. Without a checksum there is no profile.

## Launching

```rust
trait Runtime {
    /// Make sure everything this game version needs is on disk.
    fn prepare(&self, ctx: &mut LaunchCtx) -> Result<Prepared>;
}

impl Prepared {
    /// The process to spawn.
    fn command(&self, session: &Session) -> GameCommand;
}
```

`Prepared` is a program and its arguments, with gaps where the session goes, so it
holds no token. What does hold it shows `***` instead in its `Debug`.

The **Java runtime** (`sunset-launch`):

1. Read the version JSON; apply the loader's patch (Fabric's profile JSON, or
   NeoForge's after its installer processors have run). A loader's libraries come
   first and replace those of the same group, name and classifier, its arguments
   come last, and the id stays Mojang's.
2. Filter libraries by OS and architecture rules; download libraries, assets
   and the client jar; extract natives for versions that still ship them
   separately (before 1.19), once per version and platform, leaving those alone
   that are there: a running game may be using them. A version is refused if Mojang makes no LWJGL
   natives for the platform; replacing them comes after v0.1.
   Files already on disk were checked before they got their names, so at a launch
   only their presence and size are. A full check (`Check::Full`, for `sunset
   repair`) reads all of them: each download is compared with its checksum, and
   natives and a bundled server's jars with what is in the jars they come from.
   What isn't as it should be is replaced; a file that can't be (Windows won't
   replace one in use) is reported, and the rest are carried on with.
   The version JSON, asset index and log configuration are compared with their
   SHA-1 each time: Mojang changes those without renaming them, as it did with the
   log configuration against Log4Shell. What a crashed launcher left half-written is
   removed once it's an hour old, when no other launcher can be working on it.
3. Pick the JRE from the version's `javaVersion.component` (Java 25 for 26.1)
   and install it from Mojang's runtime manifest if missing. All of it is checked
   against that manifest at each launch, like the game's files, so an interrupted
   install is completed and never run. Each build has its own folder, so an update
   takes nothing away from a game that is running. A user-chosen Java overrides
   it, but is refused if its `release` file says it's older than the version needs.
4. Fill in argument templates (`${auth_access_token}`, `${game_directory}`…),
   and (after v0.1) handle the old `minecraftArguments` string. One that isn't known
   is left as it is, and what has been filled in isn't looked at again.
   Without `java.arguments`, the JVM gets those the version suggests, as it does
   since 26.1, and 4 GiB if it suggests none. `java.memory` replaces just the memory
   in those. `java.path` and `java.arguments` can run anything, so they only ever come
   from the user, never from a pack or an import.
   Newer versions (1.21, but not 1.17) extract natives themselves, to a folder they
   are told. It's one of the instance's, so that instances don't share it.
   Some arguments depend on the Windows version, which `sunset-mojang` reads
   with Microsoft's `windows-version`.
5. Spawn with the game directory as the working directory; stream stdout and
   stderr into a per-launch log, with times in UTC. Mojang's log configuration is
   always used, and has the game print log4j's XML. A small reader handles what
   log4j writes and nothing else; anything it can't read is logged as it is.
   The access token is replaced with `***` before anything else is done with the
   output. It's an argument of the game, so the user's other programs can see it.
   A log that can't be written doesn't stop the game. When the game has ended, what
   it printed last is waited for, but no longer than 2 seconds: a browser it opened
   may keep its outputs open. Leaving the launcher doesn't end the game.

For a **server** (`side = "server"`), the version JSON keeps its id, Java and
downloads; its libraries, arguments and log configuration are the client's, and are
left out. There are no assets or natives, so a server runs where Mojang makes no
natives. Since 1.18 the server jar is a bundle: the server and its libraries are
inside it, listed with the class to start. They are unpacked once per version into
`mojang/versions/<id>/server/`, leaving alone those that are there with the right
size, so that a loader can start the server itself and nothing lands among the
server's files. An older server jar has everything in it, and its manifest names
the class. Fabric's server profile has the same libraries as the client's, and
starts `KnotServer`, which finds the server on the classpath: the loader's
libraries, then the server's jars, given with `-cp` as the client's arguments
aren't there to give it. A server is always started with `nogui`. It plays as
nobody: there is no session, so no token to hide. It reads its commands from
its standard input, which is a `Console` that sends a line at a time; the game's
is empty. On Windows the game has no console of its own, but a server started
from a terminal shares it. So there, as elsewhere, Ctrl-C reaches the server as
well as the launcher, and the server saves its world and stops even if the
launcher is made to leave at once.

### Exporting a server

An export makes a server in a folder of its own. It's a job on the instance, and
has the versions the lock has, as installed: it doesn't update first. It comes in
three kinds:

- **For the launcher** (the default): a portable server. `sunset/` has the spec,
  the lock and `instance.placed`, which lists what of the lock's is in `mods/`
  (read by its contents, without stamps), so that the first launch there takes
  those for the launcher's own rather than importing them. Mojang's jars stay in
  the data folder of whichever launcher runs it. A mod or other file the lock wants
  that the store lacks is copied into it, when assembling, from where
  `instance.placed` says it was placed, if it's there as it was; so a folder
  copied from another computer starts without downloading its mods. `start.sh` and `start.bat` go to the
  folder they're in and run `sunset launch .` with what they're given: the
  `sunset` in `sunset/bin/` if there is one, or else the one on the `PATH`. With a
  binary given (`--with-binary`), a copy of it goes in `sunset/bin/`, with
  `COPYING` and `SOURCE.txt`, which says where its source is.
- **Online** (`--online`): only `sunset/instance.toml` (and `sunset/bin/`). It's
  installed when the launcher first starts it, as a new instance is, with what
  is newest then as its spec allows. Nothing else goes in, so neither `eula.txt`
  nor `config/` can, and the instance needn't be installed unless it's pinned.
- **Standalone** (`--standalone`): a portable server, as for the launcher, that
  also runs on a computer without the launcher and without a network, laid out
  as below. Its spec says `standalone = true`, and `sunset/instance.standalone`
  which game and loader its jars are for. No binary goes with it, as its scripts
  don't run the launcher.

The spec written for every kind is the instance's (comments and all), a
client's made a server's, without `java.path`, which is a path on this computer.
It's never pinned unless the export is told to (`--pin`), which pins the game,
loader, pack and mods to the versions installed.

- **Standalone layout.** Mojang's server jar as Mojang serves it, as
  `server.jar`: since 1.18 the bundler, which unpacks the server and its
  libraries into `versions/` and `libraries/` when it's first started. With
  Fabric, what Fabric's installer makes: `fabric-server-launch.jar`, whose
  manifest starts the loader's server launcher (the class the loader jar's own
  manifest names) and whose `fabric-server-launch.properties` names the class
  it starts in turn (the profile's, `KnotServer`); the profile's libraries in
  `libraries/`, named in its manifest's `Class-Path`, or up to loader 0.12.5,
  whose launcher needs them inside it, copied into it as the installer does
  (the first file of each name, `META-INF/services/` put together, signatures
  left out). It's made the same each time, so it's only written again when it
  changes. `fabric-server-launcher.properties` names `server.jar`, as the loader
  would write on the first start. Fabric loaders before 0.4.4, which have no
  server launcher, aren't handled. Next to them, `mods/` and the server's other
  files, and `start.sh` and `start.bat`, which go to the folder they're in and run
  `java` with the user's memory and JVM arguments, `-jar` and the jar, `nogui`,
  then what the script is given. An argument `start.bat` can't pass on (with a
  quote or a line break) stops the export.
- **Keeping a standalone server** (any server with `standalone = true`): a
  launch puts its jars and scripts in its folder as its lock has them, from the
  data folder (downloading them there if needed), and runs `java -jar` on its
  own jar there, with the Java the launcher chooses, as the scripts would. An
  update gets the new jars into the data folder before it commits, and puts them
  in the folder after; so does a rollback, which may have to download them. If
  that fails, the change stays made and the launch after tries again. Files that
  are there with the right size are left alone. When the game or loader isn't
  the one `instance.standalone` names (or nothing does), `libraries/`,
  `versions/` and Fabric's files are removed first, and the record is written
  once all is in place.
- **Java** isn't in a standalone folder, as it may go to another kind of computer. The
  scripts run `java`, or the one `JAVA` names, and say which version it needs.
- **A server** is copied as it is, once assembled: its world, `server.properties`
  and the rest of `game/`. Links are followed. Its world is held as for a backup,
  so one that is open stops the export. Its logs, crash reports and `.fabric/` are
  left out.
- **A client** (in a full export) is resolved again as a server, without its lock, with its game,
  loader, pack and mod versions pinned to the lock's: what runs only on clients is
  left out, and what runs only on servers, which the client has no version of, gets
  the newest that fits, as its policy allows. Its pack is read for a server, with
  the same choice of optional files. Only the mods and the pack's files go in the
  folder: not the client's worlds, and nothing else in its `game/`, unless the
  export is told to take its `config/` too. That comes with what the player changed
  there, but without the files its pack has otherwise for a server, or only for
  clients, which are left out and reported, so the pack's server files stay. The
  instance doesn't change.
- **Left out and reported:** what the instance (or its pack) has where the
  launcher's own files go (`start.sh`, `start.bat` and `sunset`, and in a
  standalone export, or from a standalone server, `server.jar`, Fabric's
  `fabric-server-launch.jar` and `fabric-server-launcher.properties`,
  `libraries` and `versions` too) and `eula.txt`. Whoever runs the server accepts the EULA there, unless the export is
  told to accept it, and then it writes one that says so and when.
- **All or nothing.** The folder can't be there already, nor be inside the
  instance's game directory, which would be copied into itself. It's made beside where it
  goes, under a name of the launcher's, and renamed into place once finished; a
  failure or cancelling removes it.

### Repairing

A launch trusts what it finds: files in the store and those it placed are read
again only if their stamps changed, and the game's files only if their sizes
did. A repair (`Launcher::repair`, a job on the instance) reads all of what the
instance uses, as installed. It doesn't update, and the lock stays as it is.

1. **The store.** Every file the lock has active (mods, resource and shader
   packs, the pack's mods and files) is read, whatever its stamp says. What is
   missing or damaged is taken back from where the launcher placed it in
   `game/`, if it's there as it was; else it's downloaded, asking the platforms
   only about the versions the lock has, not listing them. For the pack's
   files, the pack's version is looked up by id and its file read again: what
   is inside it goes back into the store as it's read, and what it names is
   downloaded. A file only a person can download is waited for as in an update.
   What can't be had again, a local jar nothing else has say, is reported.
2. **What was placed.** `mods/`, `resourcepacks/` and `shaderpacks/` are
   assembled reading every file placed, whatever its stamp says
   (`Assembly::read_all`), so a damaged jar is set aside and placed again, as
   in Assembling. If the store still lacks a file, nothing is placed. The
   pack's other files, configs and such, are the user's once changed, and are
   left alone.
3. **The game.** The lock's version, its loader's libraries, Java (unless it's
   the user's own) and a standalone server's jars and start scripts are read
   whole (`Check::Full`, see Launching), and what isn't as it should be is
   replaced. Something that stops this, being offline say, is reported with what
   was found before it, rather than failing the repair.

A repair that only reports (`report_only`, `Check::Report`, `Assembly::dry_run`)
reads the same, and changes and downloads nothing. Repairs of several instances
share what they've read (`Checked`), so Mojang's files and the store's that
instances share are read once.

`sunset repair [<instance>…] [--check]` repairs those named, or every installed
instance, with one `Checked` for them all, one after another. `--check` only
reports. It fails if anything is still not as it should be afterwards: with
`--check`, if anything isn't.

### Deleting

Deleting (`Claim::delete`, through a job on the instance, so not while it's
played) removes `instance.toml` first: from then on there is no instance, and
nothing can claim it. Then the rest of its folder goes, worlds and all, and the
backups of its worlds, with the claim still held; last, once the claim's file
is closed (Windows doesn't remove an open file), the folder itself. What can't
be removed is said, and left. A portable instance only loses `sunset/`, its
backups among them: the server's own files, its world among them, stay, and it
can be made an instance again. The store keeps the files the instance used.
`sunset delete` says what goes, worlds and backups by name and size, and asks
first, unless `--yes` is given, which is needed without a terminal.

## Jobs and events

A launch in `sunset-core` is one job, which keeps the instance from the moment
it starts until the game has ended:

1. Sign in: the instance's `account`, or else the default one. An expired Prism
   sign-in is waited for (see Prism Launcher accounts); Mojang unreachable means
   offline play. This comes first, before a long update.
2. Update, as `at-launch` says (see The update state machine).
3. Assemble `mods/` and the other folders, then prepare and start the game as
   the lock says, not the spec: the loader's kind is in the lock for that.
   What Mojang and Fabric say about the version comes from `meta/` when they
   can't be reached (see Network).
4. Each launch's log is `logs/<UTC time>.log`, in the instance's folder or a
   portable one's `sunset/`. Lines also go to the front end as
   events, and so does the game's ending, before an update made after it.
5. Cancelling the job while the game runs ends the game.

A **server** is launched in the same job, in the foreground. It signs in to
nothing (an account is refused), and its `Running` event carries its console,
for the front end to send it commands: the CLI sends it what is typed. Cancelling
the job sends it `stop`, so that it saves its world, and it's ended only if it
hasn't stopped 90 seconds later, as systemd does with a service. Running it in
the background comes after v0.1.

A server is **made** only once Minecraft's EULA is accepted: making one asks
(`Question::Eula`), and unanswered or declined, nothing is made. Its `game/`
then starts with an `eula.txt` that says so and when, written with
`instance.toml`, so that there is never one without the other. After that the
file is the server's: one the user changes or deletes is left so, and the server
says what it needs.

`sunset-core` runs work as **jobs** on a small thread pool: checks, updates,
installs, launches, imports, adding to `instance.toml`, rollbacks. Each job sends `Event`s
(progress, state changes, questions, finished) to whoever started it, through a
callback the front end gives:

- `sunset-gui` forwards events into `ossteam_ui::Sender`, which wakes the UI
  loop.
- `sunset-cli` prints steps and progress on stderr and the game's lines on
  stdout. Flags answer questions first (`--skip-backup <world>`,
  `--skip-backups`, `--even-without-backups`, `--update <when>`). What they
  don't answer is asked in the terminal; with no terminal, it goes unanswered.
  Backups are never skipped unless a flag says so. An instance is named by its
  id, or a portable one by the path to its folder: an argument with a path
  separator in it, or `.` or `..`, is a path. The CLI names a portable one back
  the same way, from the current directory when it's in or around the folder
  (`./mine`, `..`), so what it prints can be typed again; `sunset list`, and
  `sunset update` without ids, take in the portable server the current
  directory is in. The first Ctrl-C cancels
  the job, which stops as it would on its own, so a server saves its world and
  what it prints until then is logged; a second one, or one while a question
  waits in the terminal (when nothing has changed yet), leaves at once. Either
  way it exits with 130. While a job waits for files to be downloaded, the first
  Ctrl-C answers that question instead, and the next counts as the first:
  nothing reads the terminal then, so a list shown afterwards gets every key.
  `--downloads <folder>` names where those files are looked for.

A question comes in an event, and the job waits for its answer, which any copy
of the event can give. Once every copy is dropped unanswered, or the job is
cancelled, it stops and nothing changes, so a front end that can't ask has to
answer for itself (with what a flag says, say).

Two jobs never touch the same instance at once: one started while another works
on it waits, and says so with an event, then runs in the order it was started. A
per-instance lock file (`instance.busy`) guards against a second launcher process
too. Four jobs run at once. A job that panics fails with an error, and the
instance is free again.

## Authentication

An account comes from one of two places, and both are supported for good, in
every build:

- **Signing in with Microsoft**, through the launcher's own Azure app. That needs
  Mojang's approval before it can call the Minecraft API.
- **Prism Launcher**, for an account that is signed in there. It needs no approval,
  and stays when signing in with Microsoft works.

Several accounts can be added, from either place, with one default and an optional
per-instance choice. The same Minecraft profile from both is one account, with the
Microsoft sign-in used first.

### Microsoft

The device-code flow first (it works in a terminal and needs no redirect
server), then a browser redirect to a loopback port for the GUI. Tokens:
the Microsoft refresh token goes in the OS keyring; Xbox and Minecraft tokens
are re-derived as they expire.

### Prism Launcher accounts

Prism keeps its accounts in `accounts.json` in its data folder (checked against its
source, 11.1.1, 2026-12-01).

- **Only when asked.** The file isn't looked at until the user adds an account from
  Prism, and then only that account is used. What the launcher keeps is the profile's
  id and name, where the file is, and when it last found that the account owns the
  game.
- **Read-only.** The Minecraft access token is read at each launch. It is never
  logged, copied elsewhere or used in fixtures, and the file is never written. The
  refresh token isn't read at all: it belongs to Prism's app ID, and using it would
  be acting as Prism.
- **Refreshing is Prism's job.** A token lasts 24 hours. Prism gets a new one whenever
  it starts, and while open once less than 12 hours are left. When the token has
  expired, the launcher says to open Prism, watches Prism's folder, and continues by
  itself once the file has a new one. It can't tell Prism that a game is running, so starting Prism then may
  end that game's session; the launcher says so when the account is added.
- **Which accounts.** Only those of type `MSA`. Prism's offline accounts are refused,
  and what the file says about owning the game isn't believed: the launcher asks
  Mojang, with the token, when the account is added and then whenever it launches
  online. Mojang's profile has to be the account's, and its entitlements have to
  include `product_minecraft` (what Prism looks for) or `game_minecraft` (Game Pass).
  A token Mojang refuses (401 or 403) counts as expired. If Mojang can't be reached,
  the game is played offline (below).
- **Signing out.** An account removed in Prism can't be used any more, also offline.
- **Finding the file.** `PRISMLAUNCHER_DATA_DIR`, then the platform's usual place
  (`~/.local/share/PrismLauncher`, `%APPDATA%\PrismLauncher`,
  `~/Library/Application Support/PrismLauncher`), then Flatpak's. A portable Prism
  has it elsewhere, so the user can give the folder.
- **If Prism changes it.** Only `formatVersion` 3 is read. Anything else is refused
  with a message that names both versions, and other accounts go on working. Other
  launchers' account files aren't supported.

### Offline

Offline play is only for an account, from either place, that the launcher has found
to own the game. **Debug builds only** can also start with a placeholder session.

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

## Project

- **Hosting.** `github.com/ccptr/sunset-launcher`, with GitHub Actions on Linux,
  Windows and macOS.
- **User-Agent.** `sunset-launcher/<version> (+https://github.com/ccptr/sunset-launcher)`,
  with no other contact details.
- **Build order.** `sunset-types` and `sunset-resolve` first, then Modrinth, the
  store and instances, then launching, then sign-in: Prism's accounts first, as they
  need no approval, then Microsoft.

## Testing

- `sunset-resolve`: table-driven tests over hand-built catalogs, one per rule
  in PLAN.md (a mod with no version for a new release, a dependency chain
  being suspended, a pack falling behind, a non-droppable mod blocking, a
  shadowed mod coming back), plus property tests that a resolved plan never
  contains a mod whose dependency isn't active.
- API clients: recorded responses, replayed offline.
- `sunset-auth`: made-up Prism account files and recorded answers with made-up tokens.
  No test reads a real `accounts.json`.
- `sunset-loader`: recorded answers, and an ignored test against Fabric itself that
  downloads every jar of a few versions.
- `sunset-mojang` and `sunset-launch`: argument building checked against
  recorded version JSONs from several eras (1.14, 1.17, 1.21, 26.1). An ignored test
  in `sunset-launch` downloads a real version and starts it offline, debug builds
  only.
- `sunset-instance`: crash-safety tests that kill the commit at each step and
  check the instance is either fully old or fully new. The same for backups and
  restoring worlds. Locked worlds are tested with another process.
