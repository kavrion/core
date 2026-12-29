//! Dependency-graph and source-boundary ratchet for the neutral core.
//!
//! These tests fail if a service crate starts depending on a Linux ABI layer
//! (`abi-linux`), re-introduces the legacy Linux contract (`kernel-abi`), or
//! imports a non-neutral ABI crate in its source.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const SERVICE_PACKAGES: &[&str] = &[
    "kernel-core",
    "kernel-fs",
    "kernel-net",
    "kernel-drivers",
    "kernel-gfx",
    "kernel-libs",
    "kernel-services",
];

const FORBIDDEN_SERVICE_DEPS: &[&str] = &["kernel-abi", "abi-linux", "abi-native"];

struct Manifest {
    name: String,
    deps: BTreeMap<String, String>,
    features: BTreeMap<String, String>,
}

fn workspace_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .expect("repos/<crate> inside workspace")
        .to_path_buf()
}

fn parse_manifest(path: &Path) -> Manifest {
    let text = fs::read_to_string(path).expect("read Cargo.toml");
    let mut section = String::new();
    let mut name = String::new();
    let mut deps = BTreeMap::new();
    let mut features = BTreeMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim().to_string();
        let value = value.trim().to_string();
        match section.as_str() {
            "package" if key == "name" => {
                name = value.trim_matches('"').to_string();
            }
            "dependencies" => {
                deps.insert(key, value);
            }
            "features" => {
                features.insert(key, value);
            }
            _ => {}
        }
    }
    Manifest {
        name,
        deps,
        features,
    }
}

fn collect_manifests(root: &Path) -> BTreeMap<String, (PathBuf, Manifest)> {
    let repos = root.join("repos");
    let mut entries: Vec<_> = fs::read_dir(&repos)
        .expect("read repos directory")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|dir| dir.join("Cargo.toml").is_file())
        .collect();
    entries.sort();
    let mut manifests = BTreeMap::new();
    for dir in entries {
        let manifest = parse_manifest(&dir.join("Cargo.toml"));
        manifests.insert(manifest.name.clone(), (dir, manifest));
    }
    manifests
}

fn source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir)
        .expect("read src directory")
        .filter_map(Result::ok)
    {
        let path = entry.path();
        if path.is_dir() {
            source_files(&path, out);
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn services_do_not_depend_on_abi_layers() {
    let root = workspace_root();
    let manifests = collect_manifests(&root);
    for package in SERVICE_PACKAGES {
        let (_, manifest) = manifests
            .get(*package)
            .unwrap_or_else(|| panic!("missing package {package}"));
        for forbidden in FORBIDDEN_SERVICE_DEPS {
            assert!(
                !manifest.deps.contains_key(*forbidden),
                "{package} must not depend on {forbidden}"
            );
        }
    }
}

#[test]
fn neutral_contract_is_used_by_core_and_services() {
    let root = workspace_root();
    let manifests = collect_manifests(&root);
    for package in ["kernel-core", "kernel-fs", "kernel-net"] {
        let (_, manifest) = manifests.get(package).expect("package");
        assert!(
            manifest.deps.contains_key("kavrion-abi"),
            "{package} must depend on the neutral kavrion-abi contract"
        );
    }
    let (_, drivers) = manifests.get("kernel-drivers").expect("drivers");
    assert!(!drivers.deps.contains_key("kavrion-abi"));
    assert!(drivers.deps.contains_key("kernel-core"));
}

#[test]
fn abi_layers_only_depend_inwards() {
    let root = workspace_root();
    let manifests = collect_manifests(&root);
    let (_, linux) = manifests.get("abi-linux").expect("abi-linux");
    assert!(linux.deps.contains_key("kavrion-abi"));
    for dep in linux.deps.keys() {
        assert!(
            matches!(
                dep.as_str(),
                "kavrion-abi" | "kernel-core" | "kernel-services"
            ),
            "abi-linux may only depend inward on kavrion-abi/kernel-core/kernel-services, found {dep}"
        );
    }
    let (_, native) = manifests.get("abi-native").expect("abi-native");
    assert!(native.deps.contains_key("kavrion-abi"));
    for dep in native.deps.keys() {
        assert!(
            dep == "kavrion-abi",
            "abi-native only depends on kavrion-abi, found {dep}"
        );
    }
    let (_, kernel) = manifests.get("kernel").expect("kernel");
    assert!(!kernel.deps.contains_key("kernel-abi"));
    assert!(kernel.deps.contains_key("abi-native"));
    let abi_linux_dep = kernel
        .deps
        .get("abi-linux")
        .expect("optional abi-linux dep");
    assert!(
        abi_linux_dep.contains("optional = true"),
        "abi-linux must be an optional dependency of kernel"
    );
    let default = kernel
        .features
        .get("default")
        .expect("kernel default feature");
    assert!(
        !default.contains("abi-linux"),
        "abi-linux must not be enabled by kernel default features: {default}"
    );
    assert!(default.contains("abi-native"));
    let linux_feature = kernel.features.get("abi-linux").expect("abi-linux feature");
    assert!(linux_feature.contains("dep:abi-linux"));
}

#[test]
fn service_sources_have_no_abi_layer_imports() {
    let root = workspace_root();
    let manifests = collect_manifests(&root);
    let mut files = Vec::new();
    for package in [
        "kernel-core",
        "kernel-fs",
        "kernel-net",
        "kernel-drivers",
        "kernel-gfx",
        "kernel-libs",
    ] {
        let (dir, _) = manifests.get(package).expect("package");
        source_files(&dir.join("src"), &mut files);
    }
    for file in files {
        let text = fs::read_to_string(&file).expect("read source");
        for token in ["kernel_abi", "abi_linux", "abi_native"] {
            assert!(
                !text.contains(token),
                "{} contains non-neutral ABI token {token}",
                file.display()
            );
        }
    }
}

#[test]
fn manifest_names_are_unique_and_workspace_lists_them() {
    let root = workspace_root();
    let manifests = collect_manifests(&root);
    assert!(manifests.contains_key("kavrion-abi"));
    assert!(manifests.contains_key("abi-linux"));
    assert!(manifests.contains_key("abi-native"));
    assert!(manifests.contains_key("kernel-services"));
    let workspace = fs::read_to_string(root.join("Cargo.toml")).expect("workspace manifest");
    for (dir, _) in manifests.values() {
        let relative = dir
            .strip_prefix(&root)
            .expect("manifest inside workspace")
            .to_string_lossy()
            .replace('\\', "/");
        if relative == "repos/packaging" {
            continue;
        }
        let crate_manifest = fs::read_to_string(dir.join("Cargo.toml")).expect("manifest");
        if crate_manifest.contains("[workspace]") {
            continue;
        }
        assert!(
            workspace.contains(&format!("\"{relative}\"")),
            "workspace Cargo.toml must list {relative}"
        );
    }
}
