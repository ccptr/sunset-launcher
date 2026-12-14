# Sunset Launcher — Plan

A Minecraft launcher built from scratch. Its distinguishing feature: an
instance can be pinned to the **latest Minecraft version** even when its
installed mods aren't compatible yet, so players can keep playing their vanilla
worlds in instances that only carry non-world-altering mods (Sodium, Iris,
other optimization and QoL mods). Modpacks support auto-updates constrained by
Minecraft version, major modpack version, and so on.

## Scope and milestones

| | v0.1 | 1.0 | After 1.0 |
|---|---|---|---|
| Front ends | CLI only; the GUI follows in v0.2 | CLI and GUI | — |
| Loaders | Fabric | Fabric and NeoForge at minimum | More (Quilt, Forge) as wanted |
| Content sources | Modrinth and CurseForge | Modrinth and CurseForge | — |
| Content | Mods, resource packs, shader packs | Same | — |
| Minecraft versions | 1.14 and newer | 1.14 and newer | Older |
| Version channels | Releases and snapshots | Releases and snapshots | — |
| Platforms | Every platform Minecraft: Java Edition officially supports | Same | Android, maybe |
| Accounts | Microsoft, once Mojang approves the app; Prism Launcher's accounts | Same | — |
| Dedicated servers | Run in the foreground; exported as a folder | Same | Run in the background, with stop and a console to attach to |
| Imports | — | — | Prism Launcher instances |
| Game runtimes | Java Edition | Java Edition | Rust rewrites of Minecraft (planned; designed for from the start, see ARCHITECTURE.md) |

### Platforms

Minecraft: Java Edition officially supports Windows, macOS and Linux. The
launcher targets each of those on x86-64 and arm64 (Apple Silicon, Windows on
ARM, Linux arm64). Older versions lack arm64 natives (LWJGL 2 on Apple Silicon,
for example), so the launcher needs replacement natives for them, as Prism
Launcher does. Those come after v0.1, so v0.1 on arm64 runs only versions Mojang
ships arm64 natives for: on macOS and Windows 1.19 and newer (on Windows without
1.19.3's release candidates, which lack them), and on Linux none. For Linux arm64
Mojang makes neither LWJGL natives nor a Java runtime (checked 2026-11-30). v0.1
launches Minecraft 1.14 and newer, everything Fabric runs on, and refuses older
versions with a clear message.

Android isn't an official Java Edition platform. Supporting it means what
PojavLauncher and its forks do: a JRE built for Android, a patched LWJGL, and
OpenGL translated onto the device's GLES or Vulkan driver. It also needs
`ossteam-ui` to run on Android, which it doesn't yet. That puts Android after
1.0 at the earliest.

### Dedicated servers

A server is an instance of its own, with `side = "server"`: it isn't tied to a
client instance, and the two resolve and update apart. It runs the same packs and
follows the same policies, including tracking the latest version, with its worlds
backed up first. Exporting a client instance as a server folder gives a server
with exactly that instance's versions.

- **Mods.** What runs only on clients is left out of a server, and what runs only
  on servers is left out of a client. Such a mod stays listed, as for the other
  side, and isn't suspended.
- **Commands.** The same as for clients: `sunset new --server` makes one, and
  `launch`, `add`, `update` and the rest work on it. Account options are refused,
  and so are resource and shader packs.
- **EULA.** Mojang's EULA is asked about once, when the server is made, or accepted
  with `--accept-eula` where there is no terminal.
- **`server.properties`** is the user's. The launcher reads `level-name`, to know
  which world to back up, and nothing else.
- **Running** is in the foreground, with the server's console in the terminal.
  Running it in the background comes later.
- **Export** (`sunset export <instance> <folder>`) writes a folder with the
  server's mods, the pack's server files and start scripts, in one of two
  kinds. Both write `sunset/` (see Portable servers), so `sunset launch` runs
  either.
  - **For the launcher**, unless `--standalone` is passed. The folder is
    started by Sunset: its start scripts run `sunset launch` on it. Mojang's
    jars, the libraries and the loader stay in the launcher's data folder, as
    for any other instance, so a host that doesn't have them yet downloads them
    on the first start. With `--with-binary`, a copy of the `sunset` binary
    goes in the folder too, as `sunset/bin/sunset` (`sunset.exe` on Windows),
    which the scripts then use over one on the `PATH`. It is the binary doing
    the export, so it runs on hosts of the same platform. It goes with
    `COPYING` and where to get its source, since passing the folder on passes
    on a GPL program.
  - **Standalone**, with `--standalone`. The folder runs without the launcher and without a
    network. It has Mojang's server jar as Mojang serves it, as `server.jar`
    (the bundler, since 1.18), and the start scripts run that jar directly with
    `java -jar`; it unpacks itself into `versions/` and `libraries/` on its
    first start. With Fabric, Fabric's own server launcher goes in as well, as
    Fabric's installer sets it up (`fabric-server-launch.jar`, with its
    libraries in `libraries/`, or inside it up to loader 0.12.5, and
    `fabric-server-launcher.properties` naming Mojang's jar), and the scripts run
    that instead. Its `instance.toml` says `standalone = true`, so `sunset
    launch` on it runs these jars of its own too, as the scripts do, not copies
    in the data folder, and `sunset update` keeps them current (see Portable
    servers). `--with-binary` is refused with it, as its scripts don't run
    `sunset`.

  - **Online**, with `--online`: a folder for the launcher with nothing in it
    but `sunset/instance.toml` (and `sunset/bin/` with `--with-binary`). The
    server is installed online when `sunset launch` first starts it, as a new
    instance is, with what is newest then, as its spec allows. No mods, worlds,
    `config/`, start scripts or `eula.txt` go in, so `--accept-eula` and
    `--config` are refused with it, and the instance needn't be installed
    unless it's pinned.

  Either of the first two kinds has an accepted `eula.txt` only when
  `--accept-eula` is passed to the export; otherwise whoever runs it accepts the
  EULA there. `--config` takes a client's `config/` along.

  An export is never pinned unless `--pin` says so: the folder's
  `instance.toml` follows what the instance follows (a client's is its spec made
  a server's, without its account, resource packs or shader packs), so its
  updates can take newer versions. With `--pin`, its game, loader, pack and mods
  are pinned to the versions the instance has installed. A full export of a
  client still has the client's versions in it, as installed, whatever its
  `instance.toml` says. In every kind, the spec leaves out the user's
  `java.path`, which is a path on the exporting computer.
- **Running an export** with the launcher, as well as with its scripts: an
  export writes `sunset/` too (see Portable servers below), so the exported
  folder is a portable server, and `sunset launch` runs it in the foreground
  with its console, like any other server instance.
- **Portable servers.** A server instance can also live in a folder of its own
  choosing instead of `<data>/instances/<id>/`. That folder is the server's own
  directory, where it runs, with no `game/` inside; everything of the
  launcher's is in a `sunset/` folder at its top:

  ```
  myserver/
  ├── sunset/
  │   ├── instance.toml
  │   ├── instance.lock, instance.lock.prev
  │   ├── instance.journal, .placed, .busy, .restore   (only while needed)
  │   ├── instance.standalone   (a standalone one's: what its jars are for)
  │   ├── logs/<UTC time>.log
  │   └── backups/          (world backups)
  ├── server.properties
  ├── eula.txt
  ├── mods/
  ├── config/
  └── world/
  ```

  - A folder is a portable instance when `sunset/instance.toml` is in it.
    Commands take its path wherever they take an instance id
    (`sunset launch ./myserver`): an argument with a path separator in it, or
    `.` or `..`, is a path, and anything else an id. Inside, the launcher knows
    it by the folder, absolute and without links, and shows it by the folder's
    name.
  - `sunset new --server --in <dir>` makes one, in a new folder or in one a
    server ran in already, whose world, mods and `server.properties` are kept.
  - `sunset/` is the one name the launcher keeps for itself: packs, assembling,
    rollback and export leave it alone, and a pack or server folder that has a
    `sunset/` of its own at the top is refused with a clear message.
  - What every instance shares stays in the data folder: Mojang's jars and
    libraries, the store and `meta/`. The folder needs the launcher, but not in
    any particular place; on another machine the launcher downloads what's
    missing from the lock. A folder that runs without the launcher is what a
    standalone export makes.
  - World backups go in `sunset/backups/`, so they stay with the server when
    its folder is moved or copied, and need no id to find them by.
  - `sunset list` shows a portable server when the current directory is its
    folder or anywhere inside it, found by looking upward for
    `sunset/instance.toml`. The launcher keeps no list of portable servers.
  - An export writes `sunset/` with an `instance.toml` and the lock of what it
    put in the folder (an online one only the `instance.toml`), so every
    exported folder is a portable server. What it put in `mods/` is written down
    as placed by the launcher, so it isn't taken for the user's jars, and on
    another computer, whose store doesn't have those jars yet, the first launch
    copies them into its store from there. Its `instance.toml` isn't pinned
    unless `--pin` says so (see Export).
  - A server whose `instance.toml` has `standalone = true` under `[game]`, as a
    standalone export's does, keeps its jars in its folder: Mojang's server jar,
    Fabric's server launcher and its libraries, and the start scripts are the
    launcher's to keep current. An update or rollback that changes the game or
    loader replaces them, so the folder still runs with its scripts and without
    a network, and a launch puts back what is missing. What Mojang's jar
    unpacked for an older version is removed then too: `libraries/` and
    `versions/` are the launcher's in such a folder. `sunset/instance.standalone`
    says which game and loader the jars are for.
  - Not decided yet: whether clients can be portable too.

## Core idea: "track latest, drop what doesn't fit"

Each instance gets a **version policy**. For the primary use case it's
`track: latest-release` (or `latest-snapshot`). When Mojang ships a new
version, the launcher:

1. **Backs up the worlds first.** Once a world is opened in a newer version it
   can't safely go back, so every bump is one-way. If a world can't be backed
   up, there is no bump, unless the user skips its backup. They always can, but
   nothing skips one by default.
2. **Resolves the loader.** If Fabric (or another loader) doesn't support the
   new version yet, the instance launches **pure vanilla**. Fabric usually
   supports a new version within hours. NeoForge takes longer.
3. **Resolves each mod.** For each mod it looks for a compatible version on
   Modrinth. Mods without one are **suspended**: left out of the launch set,
   but still remembered, not deleted.
4. **Cascades through dependencies.** If Sodium is suspended, Iris and anything
   else that depends on it get suspended too. Fabric API is treated like any
   other mod; because nearly everything depends on it, suspending it suspends
   most of the instance.
5. **Restores mods automatically.** On each launch or background check, it
   re-checks suspended mods and brings them back once compatible versions
   exist.

### Snapshots

`track: latest-snapshot` follows whichever is newest across snapshots,
pre-releases, release candidates and releases, so a release that follows the
last snapshot is picked up too. April Fools versions are excluded unless the
user asks for them. Two things make snapshots riskier than releases, and the
launcher should say so when the channel is chosen:

- Snapshots change world formats more often, and a world opened in one can't
  go back. Backing up before each bump matters even more here.
- Few mods support snapshots. Fabric Loader usually does, Fabric API often
  does, and most other mods don't. A snapshot-tracking instance spends more of
  its time vanilla or with mods suspended.

### Safety boundary: droppable vs. required mods

Dropping Sodium is harmless. Dropping a mod that adds blocks, items or world
generation deletes or corrupts content in the world. So every mod needs a
**droppable** flag, guessed automatically and overridable by the user:

- **Automatic guess:** Modrinth says for each version where it runs (its
  `environment`). A mod marked as client only (Sodium, Iris, Zoom, most HUD
  mods) is almost certainly safe to drop. A mod that runs
  on the server side is suspect.
- **Dependencies inherit:** a mod present only as a dependency is droppable when
  every mod depending on it is, whatever its own metadata says. Modrinth lists
  Fabric API, Cloth Config and YACL as optional on both sides, so the guess
  alone would block every bump on them.
- **User override:** the user can mark any mod as droppable or required.
- **Enforcement:** an instance set to "track latest" never bumps to a version
  where a non-droppable mod would be suspended. It moves to the newest version
  that isn't blocked, never below the current one, keeps updating mods there,
  and explains what blocks the newer versions.

### Possible later feature: optimistic mode

Try to launch a mod on a version it doesn't declare support for (using
Fabric's dependency overrides) and fall back automatically if the game
crashes. Many mods work fine across minor version bumps. Out of scope for v1.

## Instance contents: groups

An instance's mods are held in **groups**, and a modpack is its own group,
bundled and separate from mods the user adds. An instance has at most one
pack.

- **Pack group.** Everything the pack installed. It updates as a unit under the
  pack's update policy (below) and is removed as a unit. The user can disable
  individual mods in it; that choice is kept as an overlay that survives pack
  updates, but the user can't change the versions of the pack's mods.
- **User group.** Mods the user added. Each follows the instance's version
  policy on its own, as in the core idea above.

How groups interact:

- **Dependencies resolve across groups.** A user mod can depend on Fabric API
  from the pack group. If the pack drops it, the user mod is suspended and the
  user is told why.
- **Duplicates.** Mods are matched by the mod id in their jar, so this works
  across Modrinth and CurseForge. If the user adds a mod the pack already has,
  the pack's copy wins and the user's entry is marked as shadowed, so it comes
  back if a pack update removes the mod.
- **The instance decides the Minecraft version.** An instance with a pack
  defaults to `follow-pack`: the Minecraft version is whatever the pack's
  update policy selects. It can instead be set to `latest-release`,
  `latest-snapshot` or `exact`, like any instance; the pack's policy then only
  chooses among pack versions for that Minecraft version.
- **Suspending a pack that falls behind.** A pack group is droppable when every
  mod in it is, overridable like a single mod. When the instance tracks latest
  and the pack has no version for the new Minecraft, a droppable pack is
  suspended whole and the user group carries on without it. Once the pack
  publishes a compatible version, it is restored at the newest version its
  policy allows. A non-droppable pack blocks the bump.

On disk, groups live in the launcher's own store, not in the instance's `mods`
folder. Files are stored once, keyed by hash, and shared between instances. At
launch the launcher assembles the `mods` folder from the active, non-suspended
mods of every group, as reflinks where the file system allows and copies
otherwise, so that nothing done in an instance can damage the store. Suspending, restoring
and shadowing then never move files the user can see as "theirs", and a pack
update can't touch the user group.

## Modpack auto-updates

The update policy works like a version range, with one rule per axis:

| Policy | Meaning |
|---|---|
| `exact` | Never update |
| `pack: 3.x` | Latest 3.x.y for the same Minecraft version |
| `mc: 1.21.x` | Latest pack version targeting 1.21.x |
| `mc: exact`, `pack: latest` | Pack updates only, never a Minecraft version change |
| `latest` | Everything |

Two problems need real design:

- **Pack version numbers aren't standardized.** Modrinth allows any string, so
  you'll see "3.2.1", "v3.2-beta" and "Release 7". Needs lenient parsing that
  falls back to ordering by publish date, plus release, beta and alpha
  channels.
- **Updating without destroying the user's changes.** The launcher records a
  hash for every file the pack installed. On update:
  - Files the user never touched get replaced.
  - Config files the user edited are kept. If the pack changed the file too,
    its new version is saved beside it as `<name>.pack-new` and reported.
  - Mods the user added are in their own group, so a pack update never
    touches them. The user's disabled-mod overlay on the pack group is kept.
  - If the update changes the Minecraft version, the worlds get backed up
    first, same as above, and can be skipped the same way.

## Components

| Component | Difficulty | Notes |
|---|---|---|
| Microsoft auth (OAuth → Xbox Live → XSTS → Minecraft token) | Medium | New Azure app IDs have to be approved by Mojang before they can call the Minecraft API. Not applied for yet (2026-11-28). An unapproved ID is refused whichever sign-in flow it uses. Prism Launcher's accounts work without it. |
| Prism Launcher accounts | Easy | Permanently supported, not a stopgap. Read-only, and Prism does the refreshing (ARCHITECTURE.md, Authentication). Users without Prism need the Microsoft sign-in. |
| Version manifest, libraries, assets, OS rules, argument templating | Medium | Lots of detail, but well documented |
| Java runtime management | Easy–Medium | Use Mojang's runtime manifest or Adoptium, picking the Java version each Minecraft version requires |
| Fabric / Quilt install | Easy | The meta API returns a ready-made profile JSON |
| NeoForge / Forge install | Hard | Requires running the installer's processors |
| Modrinth (search, versions, hash lookup, dependencies) | Easy | Open API, no key needed |
| CurseForge | Annoying | Needs an API key (see [CurseForge](#curseforge)), and some mods block third-party downloads |

## CurseForge

Supported from v0.1, alongside Modrinth.

- **API key.** Optional at build time, overridable by the user:
  - The build reads a key from an environment variable
    (`SUNSET_CURSEFORGE_API_KEY`, via `option_env!`) and embeds it. Official
    release builds get it from a CI secret, so it never sits in the repository.
    Builds without it still compile and work.
  - A user setting overrides the embedded key, or supplies one when the build
    has none.
  - With no key from either, CurseForge features are disabled, and the UI says
    why and points at the setting. Modrinth works regardless.
  - An embedded key can be pulled out of the binary; every launcher that ships
    one accepts that. If it's revoked, users can still enter their own.
- **Testing.** Live tests use a developer's key from the environment. It never
  goes in the repository or in recorded fixtures.
- **Blocked downloads.** Mod authors can disallow third-party distribution
  (`allowModDistribution: false` on the project). The API still gives a
  download URL for such files (checked 2026-12-13), but the launcher goes by the
  author's wish and never uses it, nor builds one. It lists the files the user
  has to download in a browser, watches the downloads folder (it is told of
  changes rather than looking again and again), and picks each file up by its
  SHA-1 and size, as Prism Launcher does. A file is copied into the store, not
  moved. Stopping the wait (Ctrl-C in the CLI) changes nothing.
- **Listing files.** A project's files come 50 at a time, newest first, and no
  deeper than the 10,000th. Fabric API has over 1,200 for Fabric alone, so a
  mod's list stops at the release before the oldest game version the instance
  may move to, past which nothing could be chosen (ARCHITECTURE.md, The catalog).
- **Versions.** Files have no version number: the jar's is used once it's read.
  Game versions are tags, and all of a release's snapshots share one
  (`26.4-snapshot`), which isn't taken as any game version.
- **Identifying files.** CurseForge identifies installed files by a Murmur2
  fingerprint (with whitespace stripped), not by SHA-1 or SHA-512 as Modrinth
  does. That's only needed to look up the user's own jars, which isn't built
  for either platform yet; until then the launcher doesn't compute it. Files
  are downloaded and checked by SHA-1, and stored by SHA-512 as all others; the
  SHA-1 is kept with it, so the file is found again without downloading it.
- **Adding.** `sunset add` takes `curseforge:<id>` or `curseforge:<slug>` (`cf:`
  for short, as `mr:` is for `modrinth:`), or a project's page on
  curseforge.com. A slug is only unique for one kind, which a page says, and so
  can the key: `cf:mod:<slug>`, `modpack`, `resourcepack` or `shaderpack`, or
  `m`, `mp`, `rp` and `sp` for short (with an id, the kind is checked). Without
  one, a mod's is taken first, then a resource pack's, a shader pack's and a
  modpack's.
- **Packs.** CurseForge modpacks use a zip with `manifest.json` and an
  `overrides` folder, not `.mrpack`. Both are read into the same model and feed
  the same pack-update logic (ARCHITECTURE.md, Reading packs). A pack version
  has no number until it's read: it goes by what its author called the file.

## GUI: `ossteam-ui`

The GUI arrives in v0.2; v0.1 ships the CLI only. It is built on
`ossteam-ui`, our own toolkit from the OSSteam workspace
(`~/p/OSSteam/crates/ossteam-ui`, see its ADR 0004). What that means here:

- **Stack.** winit for windows and input. Two renderers: Vulkan through `ash`
  (MoltenVK on macOS) and a software renderer, chosen with
  `--renderer auto|vulkan|software` or `OSSTEAM_UI_RENDERER`. taffy for
  flexbox layout, cosmic-text and swash for text. On Linux it uses the desktop
  portal (through `ossteam-dbus`) for the colour scheme and folder picker; on
  Windows and macOS it uses `rfd`.
- **Model.** Views are plain functions from `&state` to an `Element` tree.
  Event handlers get `&mut state` after the frame. It is synchronous: no
  executor and no futures in the GUI. Background threads wake the UI by sending
  messages through `ossteam_ui::Sender`, and an idle window doesn't redraw.
- **Consequence for the core.** Downloads, Modrinth calls and update checks run
  on worker threads and report progress to the GUI as messages. That favours
  a synchronous core (blocking HTTP such as `ureq`, plus a thread pool) over
  an async runtime bolted onto the side of the GUI.
- **Images are the app's job.** The toolkit doesn't cache images; the launcher
  decodes and scales mod icons and pack thumbnails itself and hands over
  `Arc<Image>`s. That needs a small thumbnail cache with eviction (OSSteam's
  `thumbnails.rs` is the reference).
- **Dependency.** It isn't published, so the launcher depends on it by git:

  ```toml
  ossteam-ui = { git = "https://github.com/ccptr/OSSteam.git" }
  ```

  `Cargo.lock` pins the revision; bump it deliberately with
  `cargo update -p ossteam-ui`. For working on both at once, a local
  `[patch."https://github.com/ccptr/OSSteam.git"]` pointing at
  `../OSSteam/crates/ossteam-ui` can override it without being committed. It
  inherits OSSteam's workspace settings: Rust 1.98.1 (pinned in OSSteam's `rust-toolchain.toml`), edition
  2024. The launcher should pin the same toolchain. The Slang shaders are
  checked in as compiled `.spv`, so building doesn't need `slangc`.
- **License.** `ossteam-ui` and `ossteam-dbus` are LGPL-2.1-or-later, so they
  allow the launcher to use any license; the rest of OSSteam is
  GPL-2.0-or-later and isn't used. The launcher itself is GPL-2.0-or-later
  (see [License](#license)).

## License

GPL-2.0-or-later. The full text is in `COPYING`. Crates declare
`license = "GPL-2.0-or-later"` (through `[workspace.package]`), and source
files start with `// SPDX-License-Identifier: GPL-2.0-or-later`.

## Minecraft in 2026

Checked on 2026-11-28:

- **Version naming.** From 26.1, releases are numbered by year and drop
  (`26.1`, `26.1.2`) and snapshots are named `26.1-snapshot-N`, replacing
  `1.21.x` and `25w41a`. The launcher orders versions by Mojang's manifest,
  not by parsing names (ARCHITECTURE.md, Versions).
- **No obfuscation.** 26.1 is the first unobfuscated release. Fabric no longer
  needs Intermediary mappings for it, and it requires Java 25.
- **A clean break for mods.** No mod built for 1.21.11 or older works on 26.1.
  That's exactly the situation this launcher is for: a "track latest"
  instance would have moved to 26.1 vanilla straight away and picked mods
  back up as they were ported.

## Structure

A Rust workspace split into crates where there's a real boundary: a
synchronous core, a CLI built on it first, then the GUI. The crate list, data
model, instance file format and update state machine are in
[ARCHITECTURE.md](ARCHITECTURE.md).
