//! GitHub Actions workflow helpers: `workflow_dispatch` input discovery and YAML validation.

use yaml_rust2::{Yaml, YamlLoader};

#[derive(Debug, Clone, PartialEq)]
pub enum InputKind {
    Text,
    Boolean,
    Number,
    Choice(Vec<String>),
    Environment,
}

#[derive(Debug, Clone)]
pub struct DispatchInput {
    pub name: String,
    pub description: String,
    pub required: bool,
    pub default: String,
    pub kind: InputKind,
}

/// Render a scalar YAML node as a plain string ("" for null/collections).
fn scalar(y: &Yaml) -> String {
    match y {
        Yaml::String(s) | Yaml::Real(s) => s.clone(),
        Yaml::Integer(i) => i.to_string(),
        Yaml::Boolean(b) => b.to_string(),
        _ => String::new(),
    }
}

fn truthy(y: &Yaml) -> bool {
    match y {
        Yaml::Boolean(b) => *b,
        Yaml::String(s) => s.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

/// Look up a key in a mapping, comparing scalar keys as strings.
fn get<'a>(map: &'a Yaml, key: &str) -> Option<&'a Yaml> {
    map.as_hash()?
        .iter()
        .find(|(k, _)| scalar(k) == key)
        .map(|(_, v)| v)
}

/// Returns `Ok(None)` if the workflow has no `workflow_dispatch` trigger,
/// otherwise the declared inputs in source order.
pub fn parse_dispatch(yaml_src: &str) -> anyhow::Result<Option<Vec<DispatchInput>>> {
    let docs = YamlLoader::load_from_str(yaml_src).map_err(|e| anyhow::anyhow!("{e}"))?;
    let Some(doc) = docs.first() else {
        return Ok(None);
    };
    // YAML 1.1 parsers read a bare `on` key as boolean true; accept both spellings.
    let on = doc.as_hash().and_then(|h| {
        h.iter()
            .find(|(k, _)| matches!(k, Yaml::Boolean(true)) || scalar(k) == "on")
            .map(|(_, v)| v)
    });
    let Some(on) = on else { return Ok(None) };
    let dispatch = match on {
        Yaml::String(s) if s == "workflow_dispatch" => return Ok(Some(Vec::new())),
        Yaml::Array(a) => {
            let found = a.iter().any(|v| scalar(v) == "workflow_dispatch");
            return Ok(found.then(Vec::new));
        }
        Yaml::Hash(_) => match get(on, "workflow_dispatch") {
            Some(d) => d,
            None => return Ok(None),
        },
        _ => return Ok(None),
    };
    let mut out = Vec::new();
    if let Some(Yaml::Hash(inputs)) = get(dispatch, "inputs") {
        for (name, spec) in inputs {
            let field = |k: &str| get(spec, k).map(scalar).unwrap_or_default();
            let kind = match field("type").as_str() {
                "boolean" => InputKind::Boolean,
                "number" => InputKind::Number,
                "environment" => InputKind::Environment,
                "choice" => InputKind::Choice(
                    get(spec, "options")
                        .and_then(Yaml::as_vec)
                        .map(|v| v.iter().map(scalar).collect())
                        .unwrap_or_default(),
                ),
                _ => InputKind::Text,
            };
            out.push(DispatchInput {
                name: scalar(name),
                description: field("description"),
                required: get(spec, "required").is_some_and(truthy),
                default: field("default"),
                kind,
            });
        }
    }
    Ok(Some(out))
}

/// YAML syntax check. The error message names the 1-based line and column.
pub fn validate(yaml_src: &str) -> Result<(), String> {
    YamlLoader::load_from_str(yaml_src)
        .map(|_| ())
        .map_err(|e| {
            let m = e.marker();
            format!("line {}, column {}: {}", m.line(), m.col() + 1, e.info())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_dispatch() {
        assert!(parse_dispatch("on: push\njobs: {}\n").unwrap().is_none());
        assert!(
            parse_dispatch("on: [push, pull_request]\n")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_dispatch("on:\n  push:\n    branches: [main]\n")
                .unwrap()
                .is_none()
        );
        assert!(parse_dispatch("name: x\n").unwrap().is_none());
        assert!(parse_dispatch("").unwrap().is_none());
    }

    #[test]
    fn simple_forms() {
        assert_eq!(
            parse_dispatch("on: workflow_dispatch\n")
                .unwrap()
                .unwrap()
                .len(),
            0
        );
        assert!(
            parse_dispatch("on: [push, workflow_dispatch]\n")
                .unwrap()
                .is_some()
        );
        assert!(
            parse_dispatch("on:\n  push:\n  workflow_dispatch:\n")
                .unwrap()
                .is_some()
        );
        assert!(
            parse_dispatch("on:\n  - workflow_dispatch\n")
                .unwrap()
                .is_some()
        );
        // Quoted key and the YAML 1.1 boolean spelling.
        assert!(
            parse_dispatch("\"on\": workflow_dispatch\n")
                .unwrap()
                .is_some()
        );
        assert!(
            parse_dispatch("true: workflow_dispatch\n")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn inputs_in_order() {
        let src = r#"
name: Deploy
on:
  workflow_dispatch:
    inputs:
      zeta:
        description: "Last alphabetically, first in file"
        required: true
        default: hello
      flag:
        type: boolean
        default: false
      count:
        type: number
        default: 3
      level:
        type: choice
        description: Log level
        options: [info, warning, debug]
        default: warning
      env:
        type: environment
        required: "true"
      bare:
  push:
jobs: {}
"#;
        let ins = parse_dispatch(src).unwrap().unwrap();
        let names: Vec<_> = ins.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(names, ["zeta", "flag", "count", "level", "env", "bare"]);
        assert!(ins[0].required && ins[0].kind == InputKind::Text && ins[0].default == "hello");
        assert_eq!(ins[1].kind, InputKind::Boolean);
        assert_eq!(ins[1].default, "false");
        assert_eq!(
            (ins[2].kind.clone(), ins[2].default.as_str()),
            (InputKind::Number, "3")
        );
        assert_eq!(
            ins[3].kind,
            InputKind::Choice(vec!["info".into(), "warning".into(), "debug".into()])
        );
        assert_eq!(ins[3].description, "Log level");
        assert!(ins[4].required && ins[4].kind == InputKind::Environment);
        assert!(!ins[5].required && ins[5].kind == InputKind::Text && ins[5].default.is_empty());
    }

    #[test]
    fn syntax_errors() {
        assert!(validate("a: 1\nb: [1, 2]\n").is_ok());
        let e = validate("a: 1\nb: [1, 2\nc: 3\n").unwrap_err();
        assert!(e.starts_with("line "), "{e}");
        let e = validate("a: 1\nb: c: d\n").unwrap_err();
        assert!(e.starts_with("line 2"), "{e}");
        assert!(parse_dispatch("on: [\n").is_err());
    }
}
