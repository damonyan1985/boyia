//! Path builtin: lexical path joining, no filesystem access.

#![allow(dead_code)]

use boyia_plugin_sdk::{boyia_class, BoyiaScalar};
use std::path::{Component, Path, PathBuf};

fn path_normalize(path: &str) -> String {
    let mut out = PathBuf::new();
    for component in Path::new(path).components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out.to_string_lossy().into_owned()
}

fn path_join(base: &str, rel: &str) -> String {
    if rel.is_empty() {
        return base.to_string();
    }
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        return path_normalize(rel);
    }
    let joined = Path::new(base).join(rel_path);
    path_normalize(&joined.to_string_lossy())
}

/// Convert a scalar vararg into a path segment; arrays/maps are not path segments.
fn scalar_to_string(s: BoyiaScalar) -> Option<String> {
    match s {
        BoyiaScalar::Str(s) => Some(s),
        BoyiaScalar::Int(n) => Some(n.to_string()),
        BoyiaScalar::Float(n) => Some(n.to_string()),
        BoyiaScalar::Arr(_) | BoyiaScalar::Map(_) => None,
    }
}

struct PathPluginBuiltins;

#[boyia_class(name = "PathPlugin", registrar = builtin_path_plugin_class)]
impl PathPluginBuiltins {
    /// Join any number of string path segments and normalize `.` / `..`;
    /// an absolute segment replaces everything before it.
    #[boyia_builtin_method(method = "join", varargs)]
    fn path_join_builtin(parts: Vec<String>) -> String {
        parts
            .into_iter()
            .fold(String::new(), |acc, part| path_join(&acc, &part))
    }

    /// Join any number of scalar path segments (strings / numbers) and normalize
    /// `.` / `..`; an absolute segment replaces everything before it.
    #[boyia_builtin_method(method = "joinAny", varargs)]
    fn path_join_any_builtin(parts: Vec<BoyiaScalar>) -> String {
        parts
            .into_iter()
            .filter_map(scalar_to_string)
            .fold(String::new(), |acc, part| path_join(&acc, &part))
    }
}
