# Sunset Launcher — Plan

A Minecraft launcher built from scratch. Its distinguishing feature: an
instance can be pinned to the **latest Minecraft version** even when its
installed mods aren't compatible yet, so players can keep playing their vanilla
worlds in instances that only carry non-world-altering mods (Sodium, Iris,
other optimization and QoL mods). Modpacks support auto-updates constrained by
Minecraft version, major modpack version, and so on.

## Core idea: "track latest, drop what doesn't fit"

Each instance gets a **version policy**. For the primary use case it's
`track: latest-release` (or `latest-snapshot`). When Mojang ships a new
version, the launcher:

1. **Backs up the worlds first.** This step is required. Once a world is opened
   in a newer version it can't safely go back, so every bump is one-way and
   needs a snapshot taken before it.
2. **Resolves the loader.** If Fabric (or another loader) doesn't support the
   new version yet, the instance launches **pure vanilla**. Fabric usually
   supports a new version within hours. NeoForge takes longer.
3. **Resolves each mod.** For each mod it looks for a compatible version on
   Modrinth. Mods without one are **suspended**: left out of the launch set,
   but still remembered, not deleted.
4. **Cascades through dependencies.** If Sodium is suspended, Iris and anything
   else that depends on it get suspended too. Fabric API is a special case
   because nearly everything depends on it.
5. **Restores mods automatically.** On each launch or background check, it
   re-checks suspended mods and brings them back once compatible versions
   exist.

### Safety boundary: droppable vs. required mods

Dropping Sodium is harmless. Dropping a mod that adds blocks, items or world
generation deletes or corrupts content in the world. So every mod needs a
**droppable** flag:

- **Automatic guess:** Modrinth metadata includes `client_side` and
  `server_side`. A mod marked client-required and server-unsupported (Sodium,
  Iris, Zoom, most HUD mods) is almost certainly safe to drop. A mod that runs
  on the server side is suspect.
- **User override:** the user can mark any mod as droppable or required.
- **Enforcement:** an instance set to "track latest" refuses to bump if any
  non-droppable mod would be suspended. It blocks the update and explains why,
  rather than breaking the world.

### Possible later feature: optimistic mode

Try to launch a mod on a version it doesn't declare support for (using
Fabric's dependency overrides) and fall back automatically if the game
crashes. Many mods work fine across minor version bumps. Out of scope for v1.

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
  - Config files the user edited are kept, or the user is asked.
  - Mods the user added are kept.
  - If the update changes the Minecraft version, the worlds get backed up
    first, same as above.

## Components

| Component | Difficulty | Notes |
|---|---|---|
| Microsoft auth (OAuth → Xbox Live → XSTS → Minecraft token) | Medium | **Biggest real-world blocker:** new Azure app IDs have to be approved by Mojang before they can call the Minecraft API. Apply early; development can use the device-code flow while waiting. |
| Version manifest, libraries, assets, OS rules, argument templating | Medium | Lots of detail, but well documented |
| Java runtime management | Easy–Medium | Use Mojang's runtime manifest or Adoptium, picking the Java version each Minecraft version requires |
| Fabric / Quilt install | Easy | The meta API returns a ready-made profile JSON |
| NeoForge / Forge install | Hard | Requires running the installer's processors |
| Modrinth (search, versions, hash lookup, dependencies) | Easy | Open API, no key needed |
| CurseForge | Annoying | Needs an API key, and some mods block third-party downloads |

## GUI: `ossteam-ui`

The GUI is built on `ossteam-ui`, our own toolkit from the OSSteam workspace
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

## To verify

- **Version naming.** Mojang may have moved to year-based numbers (26.1 and so
  on) and stopped obfuscating the game. If so, the version-range parser can't
  assume `1.x.y`, and the loader landscape may have shifted. Confirm the
  current state before designing that part.

## Open decisions

1. **Language and structure.** The GUI is `ossteam-ui` (decided), so the
   launcher is Rust. Suggestion: a workspace with a synchronous core library,
   a CLI built on it first, then the GUI.
2. **Loaders for v1.** Suggestion: Fabric only, since Sodium, Iris and Lithium
   are Fabric-first; add Quilt and NeoForge later.
3. **Content sources.** Modrinth only at first, or CurseForge from day one?
4. **Snapshots.** Should "track latest" support snapshots too, or only
   releases?
5. **Droppable classification.** Automatic guess with manual override, or treat
   mods as required unless explicitly marked droppable (stricter and safer)?
6. **Platforms.** Linux, Windows and macOS?
7. **Importing.** Import instances from Prism or the official launcher?

## Next step

Once the open decisions are answered: write up the architecture — data model,
instance file format and update state machine.
