// SPDX-License-Identifier: GPL-2.0-or-later
//! `instance.toml` and `instance.lock` as ARCHITECTURE.md shows them.

use sunset_types::*;

const HASH: &str = "sha512:00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff\
                    00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

fn spec_toml() -> String {
    format!(
        r#"
format = 1
name = "Vanilla+"

[game]
runtime = "java"
policy = "latest-release"
version = "26.1.2"
april-fools = false

[loader]
kind = "fabric"
policy = "latest"

[pack]
source = "modrinth"
project = "abc123"
policy = {{ pack = "3.x", channel = "release" }}
droppable = "auto"
disabled = ["sodium-extra"]
enabled = ["shaderpacks/x.zip"]

[[mod]]
source = "modrinth"
project = "AANobbMI"
policy = "latest"
droppable = "auto"
enabled = true

[[mod]]
source = "local"
file = "{HASH}"
file-name = "mine.jar"
track = false

[[resource-pack]]
source = "curseforge"
project = "1234"
policy = "0.6.x"

[java]
path = "/usr/bin/java"
memory = "4 GiB"
arguments = ["-XX:+UseZGC"]

[updates]
at-launch = "ask"

[backups]
keep = 5
size-budget = "20 GiB"
"#
    )
}

#[test]
fn spec_reads_and_round_trips() {
    let spec: Spec = toml::from_str(&spec_toml()).unwrap();
    assert_eq!(spec.game.policy, GamePolicy::LatestRelease);
    assert_eq!(spec.game.side, Side::Client, "a client unless it says");
    let pack = spec.pack.as_ref().unwrap();
    assert_eq!(pack.key, ModKey::Modrinth("abc123".into()));
    assert_eq!(pack.enabled, ["shaderpacks/x.zip"]);
    assert_eq!(pack.policy.mc, GameAxis::Same, "pack given without mc");
    assert_eq!(spec.mods[0], ModSpec::new(ModKey::Modrinth("AANobbMI".into())));
    assert_eq!(spec.mods[1].key, ModKey::Local(Box::new(HASH.parse().unwrap())));
    assert_eq!(spec.mods[1].file_name, Some("mine.jar".parse().unwrap()));
    assert!(spec.mods[0].track);
    assert!(!spec.mods[1].track);
    assert_eq!(spec.resource_packs[0].policy, VersionPolicy::Range("0.6.x".parse().unwrap()));
    assert_eq!(spec.java.memory, Some(ByteSize(4 << 30)));
    assert_eq!(spec.updates.at_launch, Some(AtLaunch::Ask));

    let written = toml::to_string(&spec).unwrap();
    assert_eq!(toml::from_str::<Spec>(&written).unwrap(), spec, "{written}");
    assert!(!written.contains("side"), "{written}");

    let server = Spec {
        game: GameSpec { side: Side::Server, ..spec.game.clone() },
        resource_packs: Vec::new(),
        ..spec
    };
    let written = toml::to_string(&server).unwrap();
    assert!(written.contains("side = \"server\""), "{written}");
    assert_eq!(toml::from_str::<Spec>(&written).unwrap(), server);
}

#[test]
fn spec_mistakes_are_explained() {
    let game = "[game]\npolicy = \"latest-release\"\n";
    let server = "[game]\nside = \"server\"\npolicy = \"latest-release\"\n";
    let cases = [
        ("format = 2\nname = \"a\"\n".to_owned() + game, "newer than this launcher"),
        ("format = 1\nname = \"a\"\n[game]\npolicy = \"exact\"".into(), "needs game.version"),
        ("format = 1\nname = \"a\"\n[game]\npolicy = \"follow-pack\"".into(), "needs a [pack]"),
        (
            format!("format = 1\nname = \"a\"\n{game}[[mod]]\nsource = \"local\"\nproject = \"x\""),
            "needs file",
        ),
        (format!("format = 1\nname = \"a\"\n{game}[[mod]]\nsource = \"modrinth\""), "need project"),
        (
            format!(
                "format = 1\nname = \"a\"\n{game}{0}{0}",
                "[[mod]]\nsource = \"modrinth\"\nproject = \"x\"\n"
            ),
            "listed twice",
        ),
        (
            format!(
                "format = 1\nname = \"a\"\n{game}[[mod]]\nsource = \"modrinth\"\nproject = \"x\"\nfile-name = \"x.jar\""
            ),
            "has a file-name",
        ),
        (
            format!(
                "format = 1\nname = \"a\"\n{game}[[mod]]\nsource = \"modrinth\"\nproject = \"x\"\ntrack = false"
            ),
            "has track",
        ),
        (format!("format = 1\nname = \"a\"\n{game}[java]\nmemory = \"4 MiB\""), "at least 512 MiB"),
        (format!("format = 1\nname = \"a\"\n{game}verson = \"1\""), "unknown field"),
        (format!("format = 1\nname = \"a\"\naccount = \"x\"\n{server}"), "no account"),
        (
            format!(
                "format = 1\nname = \"a\"\n{server}[[shader-pack]]\nsource = \"modrinth\"\nproject = \"x\""
            ),
            "no resource or shader packs",
        ),
    ];
    for (text, expected) in cases {
        let err = toml::from_str::<Spec>(&text).unwrap_err().to_string();
        assert!(err.contains(expected), "{text}\n→ {err}");
    }
}

#[test]
fn pack_policies() {
    #[derive(serde::Deserialize, serde::Serialize)]
    struct P {
        policy: PackPolicy,
    }
    let parse = |s: &str| toml::from_str::<P>(&format!("policy = {s}")).unwrap().policy;
    assert_eq!(parse("\"latest\""), PackPolicy::LATEST);
    assert_eq!(parse("\"exact\""), PackPolicy::EXACT);
    assert_eq!(parse("{ mc = \"1.21.x\" }").pack, VersionPolicy::Latest);
    assert_eq!(parse("{ pack = \"latest\" }").mc, GameAxis::Same);
    assert_eq!(parse("{ channel = \"beta\" }").mc, GameAxis::Any);
    for s in ["\"latest\"", "{ mc = \"1.21.x\" }", "{ pack = \"3.x\", mc = \"latest\" }"] {
        let policy = parse(s);
        let written = toml::to_string(&P { policy: policy.clone() }).unwrap();
        assert_eq!(toml::from_str::<P>(&written).unwrap().policy, policy);
    }
}

#[test]
fn lock_reads_and_round_trips() {
    let text = format!(
        r#"
format = 1
resolved-at = 2026-11-28T14:02:11Z

[game]
version = "26.1.2"
data-version = 4671

[loader]
kind = "fabric"
version = "0.18.1"

[pack]
key = "modrinth:abc123"
version-id = "Xy12"
version-number = "3.4.0"
status = "active"

[[pack.file]]
path = "config/sodium-options.json"
hash = "{HASH}"

[[mod]]
key = "modrinth:AANobbMI"
mod-id = "sodium"
group = "user"
version-id = "v1"
file = "{HASH}"
file-name = "sodium.jar"
droppable = true
status = "suspended"
reason = {{ no-version-for = "26.2" }}

[[mod]]
key = "modrinth:P7dR8mSH"
group = "user"
droppable = true
status = "shadowed"
shadowed-by = "pack"
"#
    );
    let lock: Lock = toml::from_str(&text).unwrap();
    assert_eq!(lock.mods[0].reason, Some(Reason::NoVersionFor("26.2".into())));
    assert_eq!(lock.mods[0].file_name, Some("sodium.jar".parse().unwrap()));
    assert_eq!(lock.mods[1].shadowed_by, Some(ShadowedBy::Pack(PackWord::Pack)));
    let written = toml::to_string(&lock).unwrap();
    assert!(written.contains("resolved-at = 2026-11-28T14:02:11Z"), "{written}");
    assert_eq!(toml::from_str::<Lock>(&written).unwrap(), lock);

    let mut later = lock.clone();
    later.resolved_at = None;
    assert!(later.same_as(&lock));
    later.game.held = true;
    assert!(!later.same_as(&lock));
}
