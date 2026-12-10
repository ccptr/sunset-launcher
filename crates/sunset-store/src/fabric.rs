// SPDX-License-Identifier: GPL-2.0-or-later
//! `fabric.mod.json`, read about as leniently as Fabric Loader does.

use serde_json::{Map, Value};
use sunset_types::{Environment, JarDep, JarMeta, Predicate, Provided};

pub(crate) struct FabricMod {
    /// Without what its bundled jars provide.
    pub meta: JarMeta,
    /// Paths of bundled jars inside this one.
    pub jars: Vec<String>,
}

pub(crate) fn parse(bytes: &[u8]) -> Result<FabricMod, String> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    let root: Map<String, Value> = match serde_json::from_str(text) {
        Ok(root) => root,
        Err(e) => {
            serde_json::from_str(&escape_controls(text)).map_err(|_| format!("bad JSON: {e}"))?
        }
    };
    // Before schema 1 the same things had other names.
    let old = root.get("schemaVersion").and_then(Value::as_u64).unwrap_or(0) == 0;
    let (depends, breaks, side) = match old {
        true => ("requires", "conflicts", "side"),
        false => ("depends", "breaks", "environment"),
    };
    let string = |key: &str| {
        let value = root.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
        value.map(str::to_owned).ok_or_else(|| format!("no {key}"))
    };
    let version = string("version")?;
    let environment = match root.get(side).map(|v| v.as_str().map(str::to_lowercase)) {
        None => Environment::Any,
        Some(Some(s)) => match s.as_str() {
            "" | "*" | "universal" => Environment::Any,
            "client" => Environment::Client,
            "server" => Environment::Server,
            _ => return Err(format!("unknown {side} {s:?}")),
        },
        Some(None) => return Err(format!("{side} is not a string")),
    };
    let list = |key: &str| root.get(key).and_then(Value::as_array).into_iter().flatten();
    let provides = list("provides")
        .filter_map(Value::as_str)
        .map(|id| Provided {
            id: id.to_owned(),
            version: version.clone(),
            environment: Environment::Any,
        })
        .collect();
    let jars =
        list("jars").filter_map(|jar| jar.get("file")?.as_str()).map(str::to_owned).collect();
    let meta = JarMeta {
        id: string("id")?,
        environment,
        provides,
        depends: deps(root.get(depends), depends)?,
        breaks: deps(root.get(breaks), breaks)?,
        version,
    };
    Ok(FabricMod { meta, jars })
}

fn deps(value: Option<&Value>, what: &str) -> Result<Vec<JarDep>, String> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let map = value.as_object().ok_or_else(|| format!("{what} is not an object"))?;
    map.iter()
        .map(|(id, value)| {
            let versions = predicate(value).ok_or_else(|| format!("{what} {id}: {value}"))?;
            Ok(JarDep { id: id.clone(), versions })
        })
        .collect()
}

fn predicate(value: &Value) -> Option<Predicate> {
    match value {
        Value::String(s) => s.parse().ok(),
        Value::Array(any) => {
            let any: Option<Vec<&str>> = any.iter().map(Value::as_str).collect();
            Predicate::any_of(&any?).ok()
        }
        // Schema 0.
        Value::Object(o) => o.get("version").map_or(Some(Predicate::any()), predicate),
        _ => None,
    }
}

/// Some mods have raw line breaks inside strings, which Fabric Loader accepts.
fn escape_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let (mut quoted, mut escaped) = (false, false);
    for c in text.chars() {
        if quoted && c.is_ascii_control() && !escaped {
            out.push_str(&format!("\\u{:04x}", c as u32));
            continue;
        }
        match c {
            '"' if !escaped => quoted = !quoted,
            _ => {}
        }
        escaped = quoted && c == '\\' && !escaped;
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok(json: &str) -> FabricMod {
        parse(json.as_bytes()).unwrap()
    }

    #[test]
    fn schema_1() {
        let m = ok(r#"{"schemaVersion":1,"id":"iris","version":"1.8","environment":"client",
            "provides":["oculus"],"jars":[{"file":"META-INF/jars/a.jar"}],
            "depends":{"sodium":["0.6.x","0.7.x"],"minecraft":">=1.21"},
            "breaks":{"optifabric":"*"},"recommends":{"x":5}}"#);
        assert_eq!((m.meta.id.as_str(), m.meta.environment), ("iris", Environment::Client));
        let oculus =
            Provided { id: "oculus".into(), version: "1.8".into(), environment: Environment::Any };
        assert_eq!(m.meta.provides, [oculus]);
        assert_eq!(m.jars, ["META-INF/jars/a.jar"]);
        let sodium = m.meta.depends.iter().find(|d| d.id == "sodium").unwrap();
        assert!(sodium.versions.matches("0.7.2") && !sodium.versions.matches("0.8"));
        assert_eq!(m.meta.breaks[0].id, "optifabric");
    }

    #[test]
    fn schema_0() {
        let m = ok(r#"{"id":"old","version":"1","side":"client",
            "requires":{"fabric":{"version":">=0.2"},"x":"*"},"conflicts":{"bad":"*"}}"#);
        assert_eq!(m.meta.environment, Environment::Client);
        assert_eq!((m.meta.depends.len(), m.meta.breaks.len()), (2, 1));
    }

    #[test]
    fn lenient_text() {
        let m = ok(
            "\u{feff}{\"schemaVersion\":1,\"id\":\"a\",\"version\":\"1\",\n\"description\":\"two\nlines\\\"\tx\"}",
        );
        assert_eq!(m.meta.id, "a");
    }

    #[test]
    fn refuses() {
        for json in [
            "",
            "[]",
            "{}",
            r#"{"schemaVersion":1,"id":"a"}"#,
            r#"{"schemaVersion":1,"id":"","version":"1"}"#,
            r#"{"schemaVersion":1,"id":"a","version":"1","environment":"moon"}"#,
            r#"{"schemaVersion":1,"id":"a","version":"1","depends":{"b":">=${x}"}}"#,
            r#"{"schemaVersion":1,"id":"a","version":"1","depends":["b"]}"#,
        ] {
            assert!(parse(json.as_bytes()).is_err(), "{json}");
        }
    }
}
