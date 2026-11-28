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

## To verify

- **Version naming.** Mojang may have moved to year-based numbers (26.1 and so
  on) and stopped obfuscating the game. If so, the version-range parser can't
  assume `1.x.y`, and the loader landscape may have shifted. Confirm the
  current state before designing that part.

## Open decisions

1. **Language and UI.** Suggestion: a Rust core library with a CLI first, then
   a GUI (Tauri, iced or egui).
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
