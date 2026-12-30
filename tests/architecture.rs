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

fn is_test_only_path(path: &Path) -> bool {
    if path
        .components()
        .any(|component| component.as_os_str().to_str() == Some("tests"))
    {
        return true;
    }
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    name == "tests.rs"
        || name.starts_with("tests_")
        || name.ends_with("_tests.rs")
        || name == "test_support.rs"
}

fn production_source_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut all = Vec::new();
    source_files(dir, &mut all);
    all.sort();
    for path in all {
        if !is_test_only_path(&path) {
            out.push(path);
        }
    }
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn raw_string_prefix(bytes: &[u8], index: usize) -> Option<(usize, usize)> {
    let mut cursor = index;
    if bytes.get(cursor) == Some(&b'b') {
        if bytes.get(cursor + 1) == Some(&b'r') {
            cursor += 1;
        } else {
            return None;
        }
    } else if bytes.get(cursor) != Some(&b'r') {
        return None;
    }
    if index > 0 && is_ident_byte(bytes[index - 1]) {
        return None;
    }
    let mut hashes = 0usize;
    let mut probe = cursor + 1;
    while bytes.get(probe) == Some(&b'#') {
        hashes += 1;
        probe += 1;
    }
    if bytes.get(probe) == Some(&b'"') {
        Some((probe - index + 1, hashes))
    } else {
        None
    }
}

fn skip_quoted_string(bytes: &[u8], index: usize) -> Option<usize> {
    if bytes.get(index) != Some(&b'"') {
        return None;
    }
    let mut cursor = index + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'\\' => cursor = (cursor + 2).min(bytes.len()),
            b'"' => return Some(cursor + 1),
            _ => cursor += 1,
        }
    }
    Some(bytes.len())
}

fn skip_raw_string(bytes: &[u8], index: usize, prefix_len: usize, hashes: usize) -> usize {
    let mut cursor = index + prefix_len;
    while cursor < bytes.len() {
        if bytes[cursor] == b'"' {
            let mut probe = cursor + 1;
            let mut matched = 0usize;
            while matched < hashes && bytes.get(probe) == Some(&b'#') {
                matched += 1;
                probe += 1;
            }
            if matched == hashes {
                return probe;
            }
        }
        cursor += 1;
    }
    bytes.len()
}

fn strip_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if let Some((prefix_len, hashes)) = raw_string_prefix(bytes, index) {
            let end = skip_raw_string(bytes, index, prefix_len, hashes);
            out.push_str(&text[index..end]);
            index = end;
            continue;
        }
        if bytes[index] == b'"' {
            let end = skip_quoted_string(bytes, index).unwrap_or(bytes.len());
            out.push_str(&text[index..end]);
            index = end;
            continue;
        }
        if bytes[index] == b'\'' {
            let mut end = None;
            if index + 2 < bytes.len() && bytes[index + 1] == b'\\' {
                let mut probe = index + 2;
                let limit = (index + 12).min(bytes.len());
                while probe < limit && bytes[probe] != b'\'' {
                    probe += 1;
                }
                if probe < bytes.len() && bytes[probe] == b'\'' {
                    end = Some(probe + 1);
                }
            } else if index + 2 < bytes.len() && bytes[index + 2] == b'\'' {
                end = Some(index + 3);
            }
            if let Some(end) = end {
                out.push_str(&text[index..end]);
                index = end;
                continue;
            }
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            out.push(' ');
            continue;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            index += 2;
            let mut depth = 1usize;
            while index < bytes.len() && depth > 0 {
                if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
                    depth += 1;
                    index += 2;
                } else if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    depth -= 1;
                    index += 2;
                } else {
                    if bytes[index] == b'\n' {
                        out.push('\n');
                    }
                    index += 1;
                }
            }
            out.push(' ');
            continue;
        }
        let ch = text[index..].chars().next().expect("char");
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

fn find_attribute_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'#') || bytes.get(start + 1) != Some(&b'[') {
        return None;
    }
    let mut index = start + 2;
    let mut depth = 1usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                index = skip_quoted_string(bytes, index)?;
            }
            b'[' => {
                depth += 1;
                index += 1;
            }
            b']' => {
                depth -= 1;
                index += 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => index += 1,
        }
    }
    None
}

fn is_cfg_test_attribute(inner: &str) -> bool {
    let compact: String = inner
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    if compact == "cfg(test)" {
        return true;
    }
    compact
        .strip_prefix("cfg(all(")
        .and_then(|rest| rest.strip_suffix(')'))
        .is_some_and(|args| args.split(',').any(|arg| arg == "test"))
}

fn skip_item_end(bytes: &[u8], start: usize) -> usize {
    let mut index = start;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            index = skip_quoted_string(bytes, index).unwrap_or(bytes.len());
            continue;
        }
        if let Some((prefix_len, hashes)) = raw_string_prefix(bytes, index) {
            index = skip_raw_string(bytes, index, prefix_len, hashes);
            continue;
        }
        match bytes[index] {
            b'(' => {
                paren_depth += 1;
                index += 1;
            }
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                index += 1;
            }
            b'[' => {
                bracket_depth += 1;
                index += 1;
            }
            b']' => {
                bracket_depth = bracket_depth.saturating_sub(1);
                index += 1;
            }
            b'{' if paren_depth == 0 && bracket_depth == 0 => {
                let mut depth = 0usize;
                while index < bytes.len() {
                    if bytes[index] == b'"' {
                        index = skip_quoted_string(bytes, index).unwrap_or(bytes.len());
                        continue;
                    }
                    if let Some((prefix_len, hashes)) = raw_string_prefix(bytes, index) {
                        index = skip_raw_string(bytes, index, prefix_len, hashes);
                        continue;
                    }
                    match bytes[index] {
                        b'{' => {
                            depth += 1;
                            index += 1;
                        }
                        b'}' => {
                            depth -= 1;
                            index += 1;
                            if depth == 0 {
                                return index;
                            }
                        }
                        _ => index += 1,
                    }
                }
                return bytes.len();
            }
            b';' if paren_depth == 0 && bracket_depth == 0 => return index + 1,
            _ => index += 1,
        }
    }
    bytes.len()
}

fn strip_test_items(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'#'
            && let Some(attribute_end) = find_attribute_end(bytes, index)
        {
            let inner = &text[index + 2..attribute_end - 1];
            if is_cfg_test_attribute(inner) {
                let mut cursor = attribute_end;
                loop {
                    while cursor < bytes.len() && bytes[cursor].is_ascii_whitespace() {
                        cursor += 1;
                    }
                    if let Some(next_end) = find_attribute_end(bytes, cursor) {
                        cursor = next_end;
                        continue;
                    }
                    break;
                }
                let end = skip_item_end(bytes, cursor);
                for byte in &bytes[index..end] {
                    if *byte == b'\n' {
                        out.push('\n');
                    }
                }
                out.push(' ');
                index = end;
                continue;
            }
            out.push_str(&text[index..attribute_end]);
            index = attribute_end;
            continue;
        }
        let ch = text[index..].chars().next().expect("char");
        out.push(ch);
        index += ch.len_utf8();
    }
    out
}

fn production_text(path: &Path) -> String {
    let text = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()));
    strip_test_items(&strip_comments(&text))
}

fn assert_file_tokens_absent(path: &Path, tokens: &[&str]) {
    let text = production_text(path);
    for token in tokens {
        assert!(
            !text.contains(token),
            "{}: production code contains forbidden token {token:?}",
            path.display()
        );
    }
}

fn assert_tree_tokens_absent(dir: &Path, tokens: &[&str]) {
    let mut files = Vec::new();
    production_source_files(dir, &mut files);
    assert!(
        !files.is_empty(),
        "no production Rust source files under {}",
        dir.display()
    );
    for file in files {
        let text = production_text(&file);
        for token in tokens {
            assert!(
                !text.contains(token),
                "{}: production code contains forbidden token {token:?}",
                file.display()
            );
        }
    }
}

fn assert_tree_contains(dir: &Path, token: &str) {
    let mut files = Vec::new();
    production_source_files(dir, &mut files);
    assert!(
        !files.is_empty(),
        "no production Rust source files under {}",
        dir.display()
    );
    for file in &files {
        if production_text(file).contains(token) {
            return;
        }
    }
    panic!(
        "expected token {token:?} in production code under {}",
        dir.display()
    );
}

fn assert_compact_absent(path: &Path, compact_token: &str) {
    let text = production_text(path);
    let compact: String = text
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    assert!(
        !compact.contains(compact_token),
        "{}: production code contains forbidden token {compact_token:?} (whitespace-insensitive)",
        path.display()
    );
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
    for package in SERVICE_PACKAGES {
        let (dir, _) = manifests
            .get(*package)
            .unwrap_or_else(|| panic!("missing package {package}"));
        production_source_files(&dir.join("src"), &mut files);
    }
    files.sort();
    for file in files {
        let text = production_text(&file);
        for token in ["kernel_abi", "abi_linux", "abi_native"] {
            assert!(
                !text.contains(token),
                "{}: production code contains non-neutral ABI token {token:?}",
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

#[test]
fn scheduler_policy_has_no_linux_cfs_weight_table() {
    let root = workspace_root();
    let path = root.join("repos/services/src/sched.rs");
    assert_file_tokens_absent(
        &path,
        &[
            "88761",
            "71755",
            "56483",
            "46273",
            "36291",
            "NICE_TO_WEIGHT",
        ],
    );
    assert_tree_contains(&root.join("repos/abi-linux/src"), "88761");
}

#[test]
fn process_wait_files_use_neutral_arch_facade() {
    let root = workspace_root();
    for relative in [
        "repos/services/src/process/table.rs",
        "repos/services/src/process/wait.rs",
        "repos/services/src/process/waitid.rs",
    ] {
        let path = root.join(relative);
        assert_file_tokens_absent(&path, &["kernel_core::arch::x86_64"]);
    }
}

#[test]
fn exec_and_dynamic_do_not_own_elf64_header() {
    let root = workspace_root();
    let tokens = &["Elf64Header", "plan_main("];
    assert_tree_tokens_absent(&root.join("repos/services/src/exec"), tokens);
    assert_tree_tokens_absent(&root.join("repos/services/src/dynamic"), tokens);
    assert_tree_contains(&root.join("repos/services/src"), "plan_main_image");
    assert_tree_contains(
        &root.join("repos/abi-linux/src/dispatch/process/exec"),
        "Elf64Header",
    );
}

#[test]
fn drm_master_and_auth_belong_to_abi_linux() {
    let root = workspace_root();
    let tokens = [
        "acquire_master",
        "release_master",
        "is_master",
        "revoke_master",
        "auth_magic",
        "get_magic",
        "CARD_MAJOR",
        "RENDER_MINOR",
    ];
    assert_tree_tokens_absent(&root.join("repos/services/src/drm"), &tokens);
    let abi_drm = root.join("repos/abi-linux/src/dispatch/io/drm");
    for token in tokens {
        assert_tree_contains(&abi_drm, token);
    }
}

#[test]
fn vfs_linux_policy_lives_in_abi_linux() {
    let root = workspace_root();
    let mutate = root.join("repos/services/src/vfs/mutate.rs");
    assert_file_tokens_absent(&mutate, &["0o777 & !", "0o777 &!", "0o777&!", "0o777& !"]);
    let mount = root.join("repos/services/src/vfs/mount.rs");
    assert_file_tokens_absent(
        &mount,
        &["\"proc\"", "\"sysfs\"", "\"devpts\"", "\"cgroup2\""],
    );
    let state = root.join("repos/services/src/vfs/state.rs");
    assert_file_tokens_absent(&state, &["/sys/fs/cgroup", "cgroup.events"]);

    let abi = root.join("repos/abi-linux/src");
    for token in [
        "\"proc\"",
        "\"sysfs\"",
        "\"devpts\"",
        "\"cgroup2\"",
        "/sys/fs/cgroup",
        "cgroup.events",
        "S_IFSOCK",
    ] {
        assert_tree_contains(&abi, token);
    }
}

#[test]
fn net_wire_constants_belong_to_abi_linux() {
    let root = workspace_root();
    assert_tree_tokens_absent(
        &root.join("repos/net/src"),
        &[
            "IFF_",
            "RTPROT_",
            "RTN_",
            "RT_SCOPE_",
            "ARPHRD_",
            "IF_OPER_",
            "RT_TABLE_",
        ],
    );
    let abi_net = root.join("repos/abi-linux/src/dispatch/net");
    for token in [
        "IFF_UP",
        "RTPROT_KERNEL",
        "RTN_UNICAST",
        "IF_OPER_UP",
        "ARPHRD_ETHER",
    ] {
        assert_tree_contains(&abi_net, token);
    }
}

#[test]
fn sysfs_fallback_has_no_linux_device_catalog() {
    let root = workspace_root();
    let path = root.join("repos/fs/src/sysfs/fallback.rs");
    assert_file_tokens_absent(&path, &["ttyS0", "226:0", "4:64"]);
    assert_tree_contains(&root.join("repos/abi-linux/src/linux_views/sysfs"), "ttyS0");
}

#[test]
fn devfs_catalog_has_no_linux_fixed_nodes() {
    let root = workspace_root();
    let path = root.join("repos/fs/src/devfs/catalog.rs");
    assert_file_tokens_absent(&path, &["ttyS0", "4, 64"]);
    let abi_devfs = root.join("repos/abi-linux/src/linux_views/devfs");
    assert_tree_contains(&abi_devfs, "ttyS0");
    assert_tree_contains(&abi_devfs, "0o1777");
}

#[test]
fn sysfs_uevent_parser_lives_in_abi_linux() {
    let root = workspace_root();
    let path = root.join("repos/fs/src/sysfs/uevent.rs");
    assert_file_tokens_absent(
        &path,
        &["pub fn parse", "fn parse(", "kobject_synth_uevent"],
    );
    let abi_sysfs = root.join("repos/abi-linux/src/linux_views/sysfs");
    assert_tree_contains(&abi_sysfs, "fn parse(");
    assert_tree_contains(&abi_sysfs, "\"change\"");
}

#[test]
fn ext4_metadata_helper_is_neutral() {
    let root = workspace_root();
    let path = root.join("repos/fs/src/ext4_fs/meta.rs");
    assert_file_tokens_absent(
        &path,
        &["linux_device_number", "Linux dev_t", "Linux `dev_t`"],
    );
}

#[test]
fn tmpfs_default_root_mode_is_not_linux_sticky() {
    let root = workspace_root();
    let path = root.join("repos/fs/src/tmpfs/options.rs");
    assert_file_tokens_absent(&path, &["TMPFS_DEFAULT_ROOT_MODE: u32 = 0o1777"]);
    assert_compact_absent(&path, "TMPFS_DEFAULT_ROOT_MODE:u32=0o1777");
    assert_tree_contains(
        &root.join("repos/abi-linux/src/linux_views/devfs"),
        "0o1777",
    );
}

#[test]
fn ninep_proto_uses_neutral_wire_names() {
    let root = workspace_root();
    let path = root.join("repos/fs/src/ninep/proto.rs");
    assert_file_tokens_absent(&path, &["const O_RDONLY", "const AT_REMOVEDIR"]);
    assert_tree_contains(&root.join("repos/fs/src/ninep"), "\"9P2000.L\"");
}

#[test]
fn gfx_drm_has_no_linux_uapi_or_master_auth() {
    let root = workspace_root();
    let tokens = [
        "DRM_IOCTL_",
        "DRM_FORMAT_",
        "DRM_CAP_",
        "EV_",
        "EVIOC",
        "set_master",
        "drop_master",
        "get_magic",
        "auth_magic",
    ];
    assert_file_tokens_absent(&root.join("repos/gfx/src/drm.rs"), &tokens);
    assert_tree_tokens_absent(&root.join("repos/gfx/src/drm"), &tokens);

    let abi_drm = root.join("repos/abi-linux/src/dispatch/io/drm");
    for token in ["DRM_IOCTL_", "DRM_FORMAT_", "DRM_CAP_"] {
        assert_tree_contains(&abi_drm, token);
    }
    let abi_input = root.join("repos/abi-linux/src/dispatch/io/input");
    let abi_input_module = root.join("repos/abi-linux/src/dispatch/io/input.rs");
    let mut input_files = Vec::new();
    production_source_files(&abi_input, &mut input_files);
    for token in ["EV_", "EVIOC"] {
        let found = production_text(&abi_input_module).contains(token)
            || input_files
                .iter()
                .any(|file| production_text(file).contains(token));
        assert!(
            found,
            "{}: expected Linux input token {token:?} in production code",
            abi_input_module.display()
        );
    }
}

#[test]
fn gfx_input_has_no_linux_keymap_or_evdev_contract() {
    let root = workspace_root();
    let path = root.join("repos/gfx/src/input.rs");
    assert_file_tokens_absent(&path, &["pub const fn ascii", "pub fn terminal_key"]);
}

#[test]
fn drivers_firmware_default_policy_is_neutral() {
    let root = workspace_root();
    assert_tree_tokens_absent(&root.join("repos/drivers/src"), &["/lib/firmware"]);
    let abi_input = root.join("repos/abi-linux/src/dispatch/io/input");
    assert_tree_contains(&abi_input, "/lib/firmware");
    assert_tree_contains(&abi_input, "HID_KEYBOARD");
    assert_tree_contains(&abi_input, "usage_to_evdev");
}

#[test]
fn native_userland_fixtures_are_gated_and_linux_abi_isolated() {
    let root = workspace_root();
    let userland = root.join("repos/tests/userland");
    let build_script = fs::read_to_string(userland.join("build.sh")).expect("read build.sh");
    for token in ["KAVRION_ABI", "KAVRION_BUILD_LINUX_FIXTURES", "linux"] {
        assert!(
            build_script.contains(token),
            "{}: missing Linux ABI gate token {token:?}",
            userland.join("build.sh").display()
        );
    }
    assert!(
        userland.join("user.ld").is_file() && userland.join("user-compositor.ld").is_file(),
        "{}: generic linker scripts must remain available",
        userland.display()
    );

    for entry in fs::read_dir(&userland).expect("read userland directory") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
            panic!(
                "{}: raw Linux ABI fixture must live under userland/linux/",
                path.display()
            );
        }
    }

    let linux_dir = userland.join("linux");
    assert!(
        linux_dir.is_dir(),
        "{}: missing Linux ABI fixture directory",
        linux_dir.display()
    );
    for fixture in [
        "echo.rs",
        "filemap.rs",
        "highmem.rs",
        "input.rs",
        "job.rs",
        "mknod.rs",
        "net.rs",
        "polltest.rs",
        "pty.rs",
        "ptyjob.rs",
        "ext4rw.rs",
        "fsat.rs",
        "fpu.rs",
        "drm.rs",
        "compositor.rs",
        "hello.rs",
        "shell.rs",
        "sig.rs",
        "sandbox.rs",
        "spin.rs",
        "tcp.rs",
        "tcp-server.rs",
        "xattrflock.rs",
        "pthread.c",
        "gpg-smoke.sh",
        "tls-smoke.sh",
        "xpm-local.sh",
        "xpm-net.sh",
        "xpm-aur.sh",
    ] {
        assert!(
            linux_dir.join(fixture).is_file(),
            "{}: missing Linux ABI fixture {fixture}",
            linux_dir.display()
        );
    }

    let compositor_path = linux_dir.join("compositor.rs");
    let compositor = production_text(&compositor_path);
    assert!(
        !compositor.contains("kernel_gfx::drm::"),
        "{}: compositor fixture must not import removed kernel_gfx::drm uAPI",
        compositor_path.display()
    );
    assert!(
        compositor.contains("DRM_IOCTL_GET_CAP"),
        "{}: compositor fixture must define its Linux DRM uAPI locally",
        compositor_path.display()
    );
}

#[test]
fn fd_linux_flags_and_ioctls_live_in_abi_linux() {
    let root = workspace_root();
    assert_file_tokens_absent(
        &root.join("repos/services/src/fd/eventfd.rs"),
        &["EFD_SEMAPHORE", "EFD_NONBLOCK", "EFD_CLOEXEC"],
    );
    assert_file_tokens_absent(
        &root.join("repos/services/src/fd/namespace.rs"),
        &["CLONE_NEWNS", "CLONE_NEWUTS"],
    );
    assert_file_tokens_absent(
        &root.join("repos/services/src/fd/char.rs"),
        &[
            ": u32 = 0x125d",
            ": u32 = 0x8008_1272",
            "BLKROSET",
            "BLKGETSIZE64",
        ],
    );
    assert_file_tokens_absent(
        &root.join("repos/services/src/fd/ops/meta.rs"),
        &["\"ttyS0\"", "\"tty0\""],
    );
    let abi = root.join("repos/abi-linux/src/dispatch");
    for (file, token) in [
        ("misc.rs", "EFD_SEMAPHORE"),
        ("namespace.rs", "CLONE_NEWNS"),
        ("io.rs", "BLKGETSIZE64"),
    ] {
        let text = production_text(&abi.join(file));
        assert!(
            text.contains(token),
            "{}: expected {token:?} in production code",
            abi.join(file).display()
        );
    }
}

#[test]
fn pending_socket_addresses_use_neutral_hooks() {
    let root = workspace_root();
    assert_file_tokens_absent(
        &root.join("repos/services/src/process/pending/complete.rs"),
        &[
            "SOCKADDR_UN_LEN",
            "encode_addr",
            "sockaddr_un",
            "sockaddr_in",
        ],
    );
    assert_file_tokens_absent(
        &root.join("repos/net/src/unix.rs"),
        &["SOCKADDR_UN_LEN", "encode_addr", "set_unix_addr_encoder"],
    );
    let abi_net = root.join("repos/abi-linux/src/dispatch/net.rs");
    assert!(
        production_text(&abi_net).contains("pending_address_writer"),
        "{}: expected pending_address_writer hook",
        abi_net.display()
    );
    assert_tree_contains(
        &root.join("repos/abi-linux/src/dispatch/net"),
        "SOCKADDR_UN_LEN",
    );
}

#[test]
fn device_numbers_use_neutral_vfs_packing() {
    let root = workspace_root();
    let device = root.join("repos/fs/src/vfs/device.rs");
    assert_file_tokens_absent(
        &device,
        &[
            "((major & 0xfff) as u64) << 8",
            "((device >> 8) & 0xfff)",
            "0xfff00",
        ],
    );
    assert_tree_contains(
        &root.join("repos/abi-linux/src/dispatch/fs"),
        "encode_linux_dev",
    );
    let state = root.join("repos/services/src/vfs/state.rs");
    assert_file_tokens_absent(&state, &["FixedNode", "ttyS0", "NEUTRAL_DEV_CATALOG"]);
    let abi_mount = root.join("repos/abi-linux/src/dispatch/fs/mount.rs");
    assert!(
        production_text(&abi_mount).contains("mode=1777"),
        "{}: expected Linux tmpfs default mode policy",
        abi_mount.display()
    );
}

#[test]
fn write_execute_default_policy_is_not_allow_user() {
    let root = workspace_root();
    let policy_path = root.join("repos/core/src/policy.rs");
    assert_file_tokens_absent(
        &policy_path,
        &["const DEFAULT_POLICY: WriteExecutePolicy = WriteExecutePolicy::AllowUser"],
    );
    assert_compact_absent(
        &policy_path,
        "constDEFAULT_POLICY:WriteExecutePolicy=WriteExecutePolicy::AllowUser",
    );
    let linux_entry = production_text(&root.join("repos/abi-linux/src/linux_entry.rs"));
    assert!(
        linux_entry.contains("set_write_execute_policy")
            && linux_entry.contains("WriteExecutePolicy::AllowUser"),
        "abi-linux/src/linux_entry.rs must install WriteExecutePolicy::AllowUser"
    );
}

fn contains_ident_word(text: &str, word: &str) -> bool {
    let bytes = text.as_bytes();
    let needle = word.as_bytes();
    let mut offset = 0usize;
    while let Some(found) = text[offset..].find(word) {
        let start = offset + found;
        let end = start + needle.len();
        let before_ok = start == 0 || !is_ident_byte(bytes[start - 1]);
        let after_ok = end == bytes.len() || !is_ident_byte(bytes[end]);
        if before_ok && after_ok {
            return true;
        }
        offset = start + needle.len();
    }
    false
}

#[test]
fn service_and_neutral_crates_have_no_unsafe_production_code() {
    let root = workspace_root();
    let manifests = collect_manifests(&root);
    for package in [
        "kernel-services",
        "kernel-fs",
        "kernel-net",
        "kernel-drivers",
        "kernel-gfx",
        "kernel-libs",
    ] {
        let (dir, _) = manifests
            .get(package)
            .unwrap_or_else(|| panic!("missing package {package}"));
        let mut files = Vec::new();
        production_source_files(&dir.join("src"), &mut files);
        files.sort();
        for file in files {
            let text = production_text(&file);
            assert!(
                !contains_ident_word(&text, "unsafe"),
                "{}: production code outside the core TCB contains unsafe",
                file.display()
            );
        }
    }
    let core_mapper = production_text(&root.join("repos/core/src/mmio_mapper.rs"));
    assert!(core_mapper.contains("unsafe impl MmioMapper"));
    let services_mapper = production_text(&root.join("repos/services/src/mmio_mapper.rs"));
    assert!(!services_mapper.contains("unsafe"));
    assert!(services_mapper.contains("install_frame_hook"));
}

#[test]
fn exec_aslr_uses_csprng_for_image_and_stack_slides() {
    let root = workspace_root();
    let exec = production_text(&root.join("repos/services/src/exec/mod.rs"));
    for token in [
        "plan_main_image_aslr",
        "plan_interp_image_aslr",
        "build_stack_with_top",
        "random_u64",
    ] {
        assert!(exec.contains(token), "exec/mod.rs must contain {token}");
    }
    let user = production_text(&root.join("repos/services/src/user.rs"));
    assert!(user.contains("random_u64"));
    assert!(user.contains("USER_STACK_TOP - slide_pages"));
    let dynamic = production_text(&root.join("repos/services/src/dynamic/mod.rs"));
    assert!(dynamic.contains("plan_main_image_aslr"));
    assert!(dynamic.contains("plan_interp_image_aslr"));
}

#[test]
fn proc_fd_magic_paths_use_service_hooks_and_open_flags() {
    let root = workspace_root();
    let path = production_text(&root.join("repos/abi-linux/src/dispatch/fs/path.rs"));
    assert!(path.contains("LINUX_O_EMPTYPATH"));
    assert!(path.contains("proc_fd_recorded_target"));
    let fs_extra = production_text(&root.join("repos/abi-linux/src/dispatch/fs_extra/mod.rs"));
    assert!(fs_extra.contains("LINUX_O_EMPTYPATH"));
    let process = production_text(&root.join("repos/abi-linux/src/dispatch/process.rs"));
    assert!(process.contains("sys_execveat"));
    let fd_open = production_text(&root.join("repos/services/src/fd/ops/open.rs"));
    assert!(fd_open.contains("fd_reopen"));
    let inotify = production_text(&root.join("repos/services/src/fd/inotify.rs"));
    assert!(inotify.contains("fd_inotify_add_watch_fd"));
    let mount = production_text(&root.join("repos/abi-linux/src/dispatch/fs/mount.rs"));
    assert!(mount.contains("resolve_mount_path"));
}

#[test]
fn iommu_devices_restrict_dma_before_bus_mastering() {
    let root = workspace_root();
    for relative in [
        "repos/services/src/e1000e.rs",
        "repos/services/src/nvme.rs",
        "repos/services/src/input/xhci.rs",
    ] {
        let text = production_text(&root.join(relative));
        assert!(
            text.contains("restrict_device_dma"),
            "{relative} must install a restricted DMA domain"
        );
        let restrict = text.find("restrict_device_dma").expect("restrict call");
        let enable = text
            .rfind("enable_pci(")
            .or_else(|| text.rfind("enable_bus_master("))
            .expect("enable call");
        assert!(
            restrict < enable,
            "{relative} must restrict DMA before enabling bus mastering"
        );
    }
    let iommu = production_text(&root.join("repos/services/src/iommu.rs"));
    assert!(iommu.contains("poll_faults"));
    assert!(iommu.contains("restrict_device_dma_areas"));
    let vtd = production_text(&root.join("repos/drivers/src/vtd.rs"));
    assert!(vtd.contains("root_context_table_is_shared"));
}
