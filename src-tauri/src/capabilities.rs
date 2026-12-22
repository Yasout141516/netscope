//! Checks that `build.rs` declares exactly the registered commands, and that
//! each window's capability file grants only the commands that window calls.

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::Value;
use tauri_specta::{BuilderConfiguration, LanguageExt};

use crate::app_commands::{APP_COMMANDS, DEBUG_ONLY_COMMANDS};

const PRINT_COMMANDS: &[&str] = &["get_print_job", "print_ready"];

/// An "exporter" that only records the names of the builder's commands.
struct CommandNames<'a>(&'a mut BTreeSet<String>);

impl LanguageExt for CommandNames<'_> {
    type Error = std::io::Error;

    fn export(self, cfg: &BuilderConfiguration, _path: &Path) -> Result<(), Self::Error> {
        self.0
            .extend(cfg.commands.iter().map(|c| c.name.to_string()));
        Ok(())
    }
}

fn registered_commands() -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    crate::specta_builder()
        .export(CommandNames(&mut names), "not-written")
        .expect("read the registered commands");
    names
}

fn names(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// Every command `build.rs` declares.
fn declared_commands() -> BTreeSet<String> {
    let declared = names(APP_COMMANDS)
        .union(&names(DEBUG_ONLY_COMMANDS))
        .cloned()
        .collect::<BTreeSet<_>>();
    assert_eq!(
        declared.len(),
        APP_COMMANDS.len() + DEBUG_ONLY_COMMANDS.len(),
        "a command is declared twice"
    );
    declared
}

struct Capability {
    windows: Vec<String>,
    /// App commands granted through `allow-<command>`, in Rust spelling.
    app_commands: BTreeSet<String>,
    /// Everything else: core and plugin permissions, and any `deny-` entry.
    other: Vec<String>,
}

fn capability(json: &str) -> Capability {
    let v: Value = serde_json::from_str(json).expect("capability is JSON");
    let strings = |key: &str| -> Vec<String> {
        v[key]
            .as_array()
            .unwrap_or_else(|| panic!("capability has a `{key}` list"))
            .iter()
            .map(|p| {
                p.as_str()
                    .expect("entries are plain identifiers")
                    .to_string()
            })
            .collect()
    };
    let mut app_commands = BTreeSet::new();
    let mut other = Vec::new();
    for permission in strings("permissions") {
        match permission.strip_prefix("allow-") {
            Some(command) if !permission.contains(':') => {
                assert!(
                    app_commands.insert(command.replace('-', "_")),
                    "{permission} is granted twice"
                );
            }
            _ => other.push(permission),
        }
    }
    Capability {
        windows: strings("windows"),
        app_commands,
        other,
    }
}

#[test]
fn every_registered_command_is_declared_in_the_manifest() {
    let expected = if cfg!(debug_assertions) {
        declared_commands()
    } else {
        names(APP_COMMANDS)
    };
    assert_eq!(registered_commands(), expected);
}

#[test]
fn the_print_window_gets_only_the_two_print_commands() {
    let print = capability(include_str!("../capabilities/print.json"));
    assert_eq!(print.windows, ["print"]);
    assert_eq!(print.app_commands, names(PRINT_COMMANDS));
    // The print page calls no core API: Rust creates, shows and closes its window.
    assert_eq!(print.other, Vec::<String>::new());
}

#[test]
fn the_main_window_gets_every_command() {
    let main = capability(include_str!("../capabilities/default.json"));
    assert_eq!(main.windows, ["main"]);
    assert_eq!(main.app_commands, declared_commands());
    assert!(
        main.other.iter().all(|p| !p.starts_with("deny-")),
        "main is denied an app command: {:?}",
        main.other
    );
    // The router page is opened from Rust only, so no window calls the plugin.
    assert!(
        main.other.iter().all(|p| !p.starts_with("opener:")),
        "main is granted the opener plugin: {:?}",
        main.other
    );
}

#[test]
fn the_capabilities_folder_holds_only_the_two_checked_files() {
    // Tauri loads every file in the folder, so a third one would grant
    // permissions these tests never read.
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    let files: BTreeSet<String> = std::fs::read_dir(&dir)
        .expect("read the capabilities folder")
        .map(|e| {
            e.expect("a folder entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(files, names(&["default.json", "print.json"]));
}
